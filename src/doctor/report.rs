//! The doctor's report: one line per check, written and flushed as the check ends.

use crate::commands::Style;
use crate::service::escape_text;
use std::io::Write;

pub struct Report<'a> {
    out: &'a mut dyn Write,
    style: Style,
    needs_root: Vec<String>,
    failed: bool,
}

impl<'a> Report<'a> {
    pub fn new(out: &'a mut dyn Write, style: Style) -> Self {
        Report {
            out,
            style,
            needs_root: Vec::new(),
            failed: false,
        }
    }

    fn line(&mut self, mark: String, name: &str, text: &str) {
        let mut s = format!("{mark} {}", clean(name, "\n  "));
        if !text.is_empty() {
            s.push_str(": ");
            s.push_str(&clean(text, "\n    "));
        }
        s.push('\n');
        self.write(&s);
    }

    /// Writes `s` and flushes; a write error fails the report.
    fn write(&mut self, s: &str) {
        if self
            .out
            .write_all(s.as_bytes())
            .and_then(|()| self.out.flush())
            .is_err()
        {
            self.failed = true;
        }
    }

    pub fn pass(&mut self, name: &str, detail: &str) {
        let mark = self.style.green("✓");
        self.line(mark, name, detail);
    }

    pub fn fail(&mut self, name: &str, fix: &str) {
        self.failed = true;
        let mark = self.style.red("✗");
        self.line(mark, name, fix);
    }

    pub fn warn(&mut self, name: &str, warning: &str) {
        let mark = self.style.yellow("!");
        self.line(mark, name, warning);
    }

    /// A line given by another side (the build user's, over the socket), written as it came but
    /// escaped (as every text here is), indented two spaces. It is not a check of this report's: it never changes `failed()`
    /// (the caller writes the check's own line), except that a write error fails.
    pub fn indented(&mut self, text: &str) {
        let s = format!("  {}\n", clean(text, "\n  "));
        self.write(&s);
    }

    /// A heading: a plain line with no mark, escaped as every text here is. It is not a check:
    /// it never changes `failed()`, except that a write error fails.
    pub fn heading(&mut self, text: &str) {
        let s = format!("{}\n", clean(text, "\n"));
        self.write(&s);
    }

    /// Another process's check failed and wrote its own line (the driver half, run as a child):
    /// the report fails with no line of its own.
    pub fn mark_failed(&mut self) {
        self.failed = true;
    }

    /// A check only root can make: collected for the reminder, not written.
    pub fn needs_root(&mut self, name: &str) {
        self.needs_root.push(name.to_string());
    }

    pub fn failed(&self) -> bool {
        self.failed
    }

    pub fn needs_root_names(&self) -> &[String] {
        &self.needs_root
    }

    /// Writes the reminder line when any name was collected (the driver half run directly).
    pub fn finish_reminder(&mut self, build: &str) {
        if self.needs_root.is_empty() {
            return;
        }
        let text = format!(
            "{} checks need root ({}): sudo factoryctl doctor {build}",
            self.needs_root.len(),
            self.needs_root.join(", ")
        );
        let mark = self.style.yellow("!");
        let s = format!("{mark} {}\n", clean(&text, "\n  "));
        self.write(&s);
    }
}

/// `text` split into its lines, each escaped (no control character but the tab reaches the
/// terminal: a line may come from the build user's side), joined again with `join`.
fn clean(text: &str, join: &str) -> String {
    text.split('\n')
        .map(escape_text)
        .collect::<Vec<_>>()
        .join(join)
}

//! `init tool` (0.3.0, #94): the tool's own config, `/etc/factoryctl/factoryctl.toml`, asked for
//! at a terminal value by value, each answer checked; then the journal namespace's settings, the
//! stricter of its `[journal]` limits and the server's. Each file is shown and written only on a
//! yes, through the one install path. The server's limits are read first: a value of theirs that
//! cannot be read stops it before anything is asked or written.

use super::install::{Confirm, Installed, Target, install_file};
use super::journal::{
    NAMESPACE_CONF, SERVICE_UNIT, SOCKET_UNIT, read_server_limits, render, stricter, summary,
};
use crate::config::Effort;
use crate::config::tool::{
    Limits, MIN_JOURNAL_MEGABYTES, TOOL_CONFIG, ToolConfig, ZERO_DAYS_WHY, ZERO_MEGABYTES_WHY,
    parse_tool,
};
use crate::doctor::sys::Runner;
use std::io::{BufRead, Write};
use std::path::Path;

const STOPPED: &str = "init tool stopped: nothing was written.";

/// What `init tool` writes, named when it is refused.
pub fn writes() -> String {
    format!("{TOOL_CONFIG} and {NAMESPACE_CONF}")
}

/// Whether `init tool` may run: as root, at a terminal (standard input and output both), since
/// it asks for every value.
pub fn may_run(is_root: bool, is_terminal: bool) -> Result<(), String> {
    if !is_root {
        return Err(format!(
            "init writes {}, which are root's: run it with sudo.",
            writes()
        ));
    }
    if !is_terminal {
        return Err(
            "init tool needs a terminal (standard input and output both): it asks for each \
             value, and no value is filled in."
                .into(),
        );
    }
    Ok(())
}

fn say(out: &mut dyn Write, s: &str) -> Result<(), String> {
    write!(out, "{s}").map_err(|e| format!("Cannot write to the terminal: {e}."))?;
    out.flush()
        .map_err(|e| format!("Cannot write to the terminal: {e}."))
}

fn read_line(input: &mut dyn BufRead, out: &mut dyn Write) -> Result<String, String> {
    let mut s = String::new();
    let n = input
        .read_line(&mut s)
        .map_err(|e| format!("Cannot read the answer: {e}."))?;
    if n == 0 {
        say(out, "\n")?;
        return Err(STOPPED.into());
    }
    Ok(s.trim().to_string())
}

/// A limit: a whole number of at least `min`, or an empty answer for none. With `zero` given, a
/// `0` is refused for that reason (an age of 0 is systemd's "no limit", a size of 0 a limit of
/// nothing; ruling R32).
fn ask_limit(
    prompt: &str,
    min: u32,
    zero: Option<&str>,
    input: &mut dyn BufRead,
    out: &mut dyn Write,
) -> Result<Option<u32>, String> {
    loop {
        say(out, &format!("{prompt}: "))?;
        let line = read_line(input, out)?;
        if line.is_empty() {
            return Ok(None);
        }
        match line.parse::<u32>() {
            Ok(0) if zero.is_some() => say(
                out,
                &format!(
                    "0 is refused, since {}: give a number, or nothing to follow the \
                     server's limit.\n",
                    zero.unwrap_or_default()
                ),
            )?,
            Ok(n) if n >= min => return Ok(Some(n)),
            Ok(_) => say(out, &format!("The number must be at least {min}.\n"))?,
            Err(_) => say(out, &format!("\"{line}\" is not a whole number.\n"))?,
        }
    }
}

fn ask_yes_no(prompt: &str, input: &mut dyn BufRead, out: &mut dyn Write) -> Result<bool, String> {
    loop {
        say(out, &format!("{prompt} (yes or no): "))?;
        match read_line(input, out)?.as_str() {
            "yes" => return Ok(true),
            "no" => return Ok(false),
            _ => say(out, "Answer yes or no.\n")?,
        }
    }
}

/// The server's effort level, or an empty answer for none.
fn ask_effort(input: &mut dyn BufRead, out: &mut dyn Write) -> Result<Option<Effort>, String> {
    loop {
        say(
            out,
            "The effort level of the sessions of a build that sets none: low, medium, high, \
             xhigh or max (empty: none here, so each build's config sets its own): ",
        )?;
        let line = read_line(input, out)?;
        match line.as_str() {
            "" => return Ok(None),
            "low" => return Ok(Some(Effort::Low)),
            "medium" => return Ok(Some(Effort::Medium)),
            "high" => return Ok(Some(Effort::High)),
            "xhigh" => return Ok(Some(Effort::Xhigh)),
            "max" => return Ok(Some(Effort::Max)),
            _ => say(out, "Answer low, medium, high, xhigh or max, or nothing.\n")?,
        }
    }
}

/// The questions, in the file's order. No answer has a default: an empty one leaves a limit out.
pub fn ask(input: &mut dyn BufRead, out: &mut dyn Write) -> Result<ToolConfig, String> {
    say(
        out,
        "Questions for factoryctl's own settings. An empty answer leaves a limit out.\n",
    )?;
    let logs = loop {
        let keep_days = ask_limit(
            "Session logs: delete a log once it is older than this many days (empty: no age \
             limit; 0: none kept once the whole build is finished)",
            0,
            None,
            input,
            out,
        )?;
        let max_megabytes = ask_limit(
            "Session logs: delete the oldest once a build's logs pass this many megabytes \
             (empty: no size limit; 0: none kept once the whole build is finished)",
            0,
            None,
            input,
            out,
        )?;
        if keep_days.is_none() && max_megabytes.is_none() {
            say(
                out,
                "At least one of the two limits is needed for the session logs: answer both \
                 again.\n",
            )?;
            continue;
        }
        break Limits {
            keep_days,
            max_megabytes,
        };
    };
    let journal = Limits {
        keep_days: ask_limit(
            "The journal of the root step's decisions: keep entries this many days (empty: the \
             server's limit)",
            1,
            Some(ZERO_DAYS_WHY),
            input,
            out,
        )?,
        max_megabytes: ask_limit(
            &format!(
                "The journal: use at most this many megabytes (empty: the server's limit; at \
                 least {MIN_JOURNAL_MEGABYTES})"
            ),
            MIN_JOURNAL_MEGABYTES,
            Some(ZERO_MEGABYTES_WHY),
            input,
            out,
        )?,
    };
    let stop_on_write_failure = ask_yes_no(
        "When the journal did not keep an entry, stop the run? yes stops it; no runs on and \
         notifies the owner",
        input,
        out,
    )?;
    let sessions_effort = ask_effort(input, out)?;
    Ok(ToolConfig {
        logs,
        journal,
        stop_on_write_failure,
        sessions_effort,
    })
}

/// `init tool` under `t`: the server's limits read through `runner`, the questions on `out` with
/// the answers from `input` (which answers the `[y/N]` too), then the tool's file and the
/// namespace's, each shown and written on a yes. A no to the first writes neither. When the
/// namespace's file was written, systemd is reloaded through `runner`.
pub fn init_tool(
    t: &Target,
    runner: &dyn Runner,
    input: &mut dyn BufRead,
    out: &mut dyn Write,
) -> Result<(), String> {
    let server = read_server_limits(runner, t.base, t.owner).map_err(|e| {
        format!(
            "Cannot work out the journal's limits: {e}. Correct it, then run this again; \
             nothing was asked or written."
        )
    })?;
    let cfg = ask(input, out)?;
    let rel = Path::new(TOOL_CONFIG.trim_start_matches('/'));
    let text = crate::config::tool::render_tool(&cfg);
    // The loader `run`, the root step and `doctor` use: the file written is one they read.
    parse_tool(&text, &t.base.join(rel)).map_err(|e| {
        format!("The answers do not make a valid config: {e}. Run this again; nothing was written.")
    })?;
    let limits = stricter(&cfg.journal, &server);
    let journal_text = render(&limits);
    let mut confirm = Confirm::Ask(input);
    if install_file(t, rel, &text, None, &mut confirm, out)? == Installed::Declined {
        return Err(format!(
            "{} was not written, nor the journal's settings.",
            t.base.join(rel).display()
        ));
    }
    say(out, &summary(&cfg.journal, &server, &limits))?;
    let journal_rel = Path::new(NAMESPACE_CONF.trim_start_matches('/'));
    let shown = t.base.join(journal_rel).display().to_string();
    match install_file(t, journal_rel, &journal_text, None, &mut confirm, out)? {
        Installed::Declined => Err(format!(
            "{shown} was not written: the journal keeps its old limits."
        )),
        Installed::Unchanged => Ok(()),
        Installed::Written => {
            let reloaded = super::reload(runner, out);
            say(
                out,
                &format!(
                    "Next: sudo systemctl enable --now \
                 {SOCKET_UNIT}; if {SERVICE_UNIT} already runs, sudo systemctl restart \
                 {SERVICE_UNIT}, so it reads its new limits. Then sudo factoryctl doctor <build> \
                 checks them.\n"
                ),
            )?;
            reloaded
        }
    }
}

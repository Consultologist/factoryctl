//! The guard: what a hook event asks for, decided against the protected list.
//!
//! `factoryctl guard` is Claude Code's PreToolUse hook. Exit 0 allows the tool call and exit 2
//! refuses it; any other outcome (a panic's 101, a crash, a hang) lets the call go ahead. So every
//! path here ends in exit 0 or 2 within [`DEADLINE`], and output never panics (a closed stdout
//! must not turn a refusal into exit 101).

#![deny(clippy::indexing_slicing)]

pub mod event;
pub mod paths;
pub mod reading;
pub mod shell;
pub mod tools;

use crate::config::{HomeLookup, SystemHomes, load_only};
use event::HookEvent;
use std::ffi::OsStr;
use std::io::{self, Read, Write};
use std::path::Path;
use std::sync::mpsc;
use std::thread;
use std::time::{Duration, Instant};
use tools::{Decision, decide};

/// Where the guard reads every build's config. A constant on purpose: no environment variable
/// or flag may change it, or a session could point the guard at a config of its own.
pub const CONFIG_DIR: &str = "/etc/factoryctl/builds";

/// The variable naming the session's build, which the session unit sets. The guard applies that
/// build's rules only, and only when its config is the one installed (decision 20).
pub const BUILD_VAR: &str = "FACTORYCTL_BUILD";

/// The guard decides within this time from its start, or refuses.
pub const DEADLINE: Duration = Duration::from_secs(5);

/// The largest hook event read; a larger one is refused.
const MAX_EVENT_BYTES: u64 = 4 * 1024 * 1024;

/// The guard's decision on the raw hook event, against the session's own build's config:
/// `build` is `FACTORYCTL_BUILD`, and `config_dir` must hold exactly one config, that build's
/// (one build per server in this release). Anything else refuses every call: the variable
/// missing, not UTF-8 or naming another build, a second config, or a config that cannot be
/// loaded. So a config moved out or swapped while a session runs never leaves that session
/// guarded by another build's rules.
pub fn evaluate(
    stdin: &[u8],
    config_dir: &Path,
    build: Option<&OsStr>,
    homes: &dyn HomeLookup,
) -> Decision {
    #[cfg(feature = "panic-test")]
    #[allow(
        clippy::panic,
        reason = "the panic-test feature makes the guard panic on request, to prove it still refuses"
    )]
    if HookEvent::parse(stdin).is_ok_and(|e| e.tool_name == "__panic__") {
        panic!("panic-test: a panic asked for by the event");
    }
    let build = match build.map(OsStr::to_str) {
        None => {
            return Decision::Refuse(format!(
                "{BUILD_VAR} is not set: the guard runs only in a factoryctl session, whose unit \
                 names its build"
            ));
        }
        Some(None) => return Decision::Refuse(format!("{BUILD_VAR} is not UTF-8")),
        Some(Some(b)) => b,
    };
    let cfg = match load_only(config_dir, build) {
        Ok(c) => c,
        Err(e) => return Decision::Refuse(format!("cannot load the build config: {e}")),
    };
    let event = match HookEvent::parse(stdin) {
        Ok(e) => e,
        Err(e) => return Decision::Refuse(format!("cannot read the hook event: {e}")),
    };
    decide(&event, std::slice::from_ref(&cfg), homes)
}

/// Write the refusal: one JSON deny line to `out`, the reason to `err`. Write errors are
/// ignored; the caller exits 2 whatever happens here.
fn write_refusal(out: &mut dyn Write, err: &mut dyn Write, reason: &str) {
    let line = serde_json::json!({
        "hookSpecificOutput": {
            "hookEventName": "PreToolUse",
            "permissionDecision": "deny",
            "permissionDecisionReason": reason,
        }
    });
    let line = serde_json::to_string(&line).unwrap_or_else(|_| {
        r#"{"hookSpecificOutput":{"hookEventName":"PreToolUse","permissionDecision":"deny","permissionDecisionReason":"the guard refused"}}"#.to_string()
    });
    let _ = writeln!(out, "{line}");
    let _ = out.flush();
    let _ = writeln!(err, "Refused by factoryctl guard: {reason}");
    let _ = err.flush();
}

/// The refusal on the process's stdout and stderr, without panicking.
pub fn emit_refusal(reason: &str) {
    write_refusal(&mut io::stdout().lock(), &mut io::stderr().lock(), reason);
}

/// The panic hook's body: the refusal, written to the given writers.
fn on_panic(out: &mut dyn Write, err: &mut dyn Write) {
    write_refusal(out, err, "the guard failed unexpectedly");
}

/// A panic anywhere in the guard writes the refusal and exits 2.
fn install_panic_hook() {
    std::panic::set_hook(Box::new(|_| {
        on_panic(&mut io::stdout().lock(), &mut io::stderr().lock());
        std::process::exit(2);
    }));
}

/// `factoryctl guard` given any argument: refuse (exit 2) without reading the event. The
/// guard's command line never reaches clap, whose `--help` and `--version` exit 0.
pub fn refuse_arguments() -> std::process::ExitCode {
    install_panic_hook();
    emit_refusal("factoryctl guard takes no arguments");
    std::process::exit(2)
}

/// Read the event from stdin, at most [`MAX_EVENT_BYTES`], and decide.
fn read_and_decide() -> Decision {
    let mut bytes = Vec::new();
    if let Err(e) = io::stdin()
        .lock()
        .take(MAX_EVENT_BYTES + 1)
        .read_to_end(&mut bytes)
    {
        return Decision::Refuse(format!("cannot read the hook event: {e}"));
    }
    if bytes.len() as u64 > MAX_EVENT_BYTES {
        return Decision::Refuse("the hook event is too large".to_string());
    }
    let build = std::env::var_os(BUILD_VAR);
    evaluate(
        &bytes,
        Path::new(CONFIG_DIR),
        build.as_deref(),
        &SystemHomes,
    )
}

/// `factoryctl guard`: decide on the event on stdin and exit 0 (allow, nothing printed) or 2
/// (refuse). Exits the process itself, so a worker still blocked on stdin cannot hold it open.
pub fn guard_main() -> std::process::ExitCode {
    let start = Instant::now();
    install_panic_hook();
    let (tx, rx) = mpsc::channel();
    let spawned = thread::Builder::new().spawn(move || {
        let _ = tx.send(read_and_decide());
    });
    let decision = match spawned {
        Err(e) => Decision::Refuse(format!("the guard could not start its worker: {e}")),
        Ok(_) => match rx.recv_timeout(DEADLINE.saturating_sub(start.elapsed())) {
            Ok(d) => d,
            Err(mpsc::RecvTimeoutError::Timeout) => {
                Decision::Refuse("the guard did not decide within 5 s".to_string())
            }
            Err(mpsc::RecvTimeoutError::Disconnected) => {
                Decision::Refuse("the guard's worker stopped without deciding".to_string())
            }
        },
    };
    match decision {
        Decision::Allow => std::process::exit(0),
        Decision::Refuse(reason) => {
            emit_refusal(&reason);
            std::process::exit(2)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn panic_hook_refuses() {
        let (mut out, mut err) = (Vec::new(), Vec::new());
        on_panic(&mut out, &mut err);
        let out = String::from_utf8(out).unwrap();
        assert_eq!(
            out,
            "{\"hookSpecificOutput\":{\"hookEventName\":\"PreToolUse\",\"permissionDecision\":\"deny\",\"permissionDecisionReason\":\"the guard failed unexpectedly\"}}\n"
        );
        assert_eq!(
            String::from_utf8(err).unwrap(),
            "Refused by factoryctl guard: the guard failed unexpectedly\n"
        );
    }

    #[test]
    fn refusal_escapes_the_reason() {
        let (mut out, mut err) = (Vec::new(), Vec::new());
        write_refusal(&mut out, &mut err, "a \"quoted\" \\path\nline");
        let out = String::from_utf8(out).unwrap();
        assert_eq!(out.lines().count(), 1);
        let v: serde_json::Value = serde_json::from_str(&out).unwrap();
        assert_eq!(
            v["hookSpecificOutput"]["permissionDecisionReason"],
            "a \"quoted\" \\path\nline"
        );
    }

    #[test]
    fn a_failing_writer_does_not_panic() {
        struct Broken;
        impl Write for Broken {
            fn write(&mut self, _: &[u8]) -> io::Result<usize> {
                Err(io::Error::from(io::ErrorKind::BrokenPipe))
            }
            fn flush(&mut self) -> io::Result<()> {
                Err(io::Error::from(io::ErrorKind::BrokenPipe))
            }
        }
        write_refusal(&mut Broken, &mut Broken, "x");
    }
}

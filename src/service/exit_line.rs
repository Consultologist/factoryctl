//! `factoryctl session --report-exit`: run by systemd as root (`ExecStopPost=+`) after the
//! session's processes are stopped; prints the final advisory `factoryctl: exit <n>` line to the
//! socket. The driver never trusts it over the first line (`refused` wins).

use crate::service::control_line;
use std::process::ExitCode;

/// `factoryctl: exit <n>`. `<n>` is `$EXIT_STATUS` only when `$EXIT_CODE` is `exited` and the
/// status is a canonical decimal 0-255; a signal, a missing value or anything else gives -1.
/// (`$SERVICE_RESULT` is not needed for the code.)
pub fn exit_line(
    exit_code: Option<&str>,
    exit_status: Option<&str>,
    _service_result: Option<&str>,
) -> String {
    let code = match (exit_code, exit_status) {
        (Some("exited"), Some(s)) => canonical_status(s),
        _ => None,
    };
    control_line(&format!("exit {}", code.unwrap_or(-1)), b"")
}

fn canonical_status(s: &str) -> Option<i32> {
    if s.is_empty() || s.len() > 3 || !s.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    if s.len() > 1 && s.starts_with('0') {
        return None;
    }
    s.parse::<i32>().ok().filter(|n| *n <= 255)
}

/// Prints the line to stdout (the socket) and exits 0: a failure here must not mark the
/// service failed on top of the session's own result.
pub fn report_exit_main() -> ExitCode {
    use std::io::Write;
    let get = |k: &str| std::env::var(k).ok();
    let line = exit_line(
        get("EXIT_CODE").as_deref(),
        get("EXIT_STATUS").as_deref(),
        get("SERVICE_RESULT").as_deref(),
    );
    let _ = std::io::stdout().write_all(line.as_bytes());
    ExitCode::SUCCESS
}

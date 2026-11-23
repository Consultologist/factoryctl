//! `GhCli`: the `Gh` trait over `gh api`. The only code that runs `gh`.
//! factoryctl never reads or passes a token; `gh` uses the calling user's own login.

use std::process::Command;

use serde_json::Value;

use super::{Gh, GhError, Method};

pub struct GhCli;

/// The arguments of `gh`: `api --method <M> <path> -f k=v …`, nothing else.
pub fn gh_cli_args(method: Method, path: &str, fields: &[(&str, &str)]) -> Vec<String> {
    let mut args = vec![
        "api".to_string(),
        "--method".to_string(),
        method.as_str().to_string(),
        path.to_string(),
    ];
    for (k, v) in fields {
        args.push("-f".to_string());
        args.push(format!("{k}={v}"));
    }
    args
}

/// The error for a failed `gh` run: the status is the NNN of `(HTTP NNN)` on stderr; the message
/// is the `message` of stdout's JSON, else the first line of stderr.
pub fn parse_failure(stdout: &str, stderr: &str) -> GhError {
    let status = stderr.find("(HTTP ").and_then(|i| {
        let rest = &stderr[i + "(HTTP ".len()..];
        let digits: String = rest.chars().take_while(char::is_ascii_digit).collect();
        digits.parse::<u16>().ok()
    });
    let from_json = serde_json::from_str::<Value>(stdout)
        .ok()
        .and_then(|v| v.get("message").and_then(Value::as_str).map(str::to_string));
    let message = from_json.unwrap_or_else(|| {
        let line = stderr.lines().next().unwrap_or("").trim();
        if line.is_empty() {
            "gh failed without a message".to_string()
        } else {
            line.to_string()
        }
    });
    GhError { status, message }
}

impl Gh for GhCli {
    fn call(&self, method: Method, path: &str, fields: &[(&str, &str)]) -> Result<Value, GhError> {
        let output = Command::new("gh")
            .args(gh_cli_args(method, path, fields))
            .output()
            .map_err(|e| GhError {
                status: None,
                message: format!("cannot run gh: {e}"),
            })?;
        let stdout = String::from_utf8_lossy(&output.stdout);
        let stderr = String::from_utf8_lossy(&output.stderr);
        if !output.status.success() {
            return Err(parse_failure(&stdout, &stderr));
        }
        if stdout.trim().is_empty() {
            return Ok(Value::Null);
        }
        serde_json::from_str(&stdout).map_err(|e| GhError {
            status: None,
            message: format!(
                "unparseable answer: {e}: {}",
                stdout.chars().take(200).collect::<String>()
            ),
        })
    }
}

//! GitHub's SSH host keys, from its `meta` (0.5.0, #143, #144): read over HTTPS, so a host key
//! is never trusted on first use. The one network read that is not through `gh`: it needs no
//! token.

use crate::doctor::sys::{Ran, Unfinished, run_clean};
use serde_json::Value;
use std::path::Path;
use std::time::Duration;

const META_URL: &str = "https://api.github.com/meta";

/// `curl`'s arguments. `--disable` must stay first, the only place it works: without it `curl`
/// reads `~/.curlrc` (it finds the home without `HOME`, so `env_clear` does not stop it), and
/// a line there (`insecure`, `proxy`, `connect-to`, `url`) could change where the keys come from.
const CURL_ARGS: [&str; 12] = [
    "--disable",
    "--proto",
    "=https",
    "--tlsv1.2",
    "--fail",
    "--silent",
    "--show-error",
    "--max-time",
    "30",
    "--max-filesize",
    "1048576",
    META_URL,
];

/// The key types GitHub publishes; any other is refused.
const KEY_TYPES: [&str; 3] = ["ssh-ed25519", "ecdsa-sha2-nistp256", "ssh-rsa"];

/// The `known_hosts` lines of `meta`'s answer: `github.com <type> <key>` for each of its
/// `ssh_keys`, in its order. Anything odd refuses the whole answer.
pub fn known_hosts(meta_json: &str) -> Result<String, String> {
    read_keys(meta_json).map_err(|cause| format!("GitHub's meta: {cause}; nothing was written"))
}

fn read_keys(meta_json: &str) -> Result<String, String> {
    let meta: Value = serde_json::from_str(meta_json).map_err(|e| format!("not JSON ({e})"))?;
    let not_strings = || "ssh_keys is not a list of strings".to_string();
    let keys = meta
        .get("ssh_keys")
        .ok_or("no ssh_keys")?
        .as_array()
        .ok_or_else(not_strings)?;
    if keys.is_empty() {
        return Err("ssh_keys is empty".to_string());
    }
    let mut lines = String::new();
    for entry in keys {
        let entry = entry.as_str().ok_or_else(not_strings)?;
        // A newline here would add a line of its own to known_hosts.
        if entry.chars().any(|c| c.is_whitespace() && c != ' ')
            || entry.matches(' ').count() > 1
            || entry.starts_with(' ')
        {
            return Err(
                "an ssh_keys entry holds whitespace other than the one space between type and key"
                    .to_string(),
            );
        }
        let (kind, key) = entry
            .split_once(' ')
            .ok_or("an ssh_keys entry is not a type and a key with one space between them")?;
        if !KEY_TYPES.contains(&kind) {
            return Err(format!("unknown key type {kind:?} in ssh_keys"));
        }
        if !is_base64(key) {
            return Err(format!("the {kind} key in ssh_keys is not standard base64"));
        }
        lines.push_str(&format!("github.com {kind} {key}\n"));
    }
    Ok(lines)
}

/// Standard base64, padded, and not empty.
fn is_base64(s: &str) -> bool {
    let data = s
        .strip_suffix("==")
        .or_else(|| s.strip_suffix('='))
        .unwrap_or(s);
    !data.is_empty()
        && s.len().is_multiple_of(4)
        && data
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'+' || b == b'/')
}

/// `curl` by its absolute path, never found through `PATH` (the `.deb` depends on `curl`).
const CURL: &str = "/usr/bin/curl";
/// The most of `meta`'s answer read, as `--max-filesize` says (a chunked answer carries no size,
/// so `--max-filesize` alone does not stop it): GitHub's is well under it. A longer answer is
/// refused.
const MAX_META: usize = 1024 * 1024;
/// How long `curl` may take, past its own `--max-time`, before it is killed.
const CURL_TIMEOUT: Duration = Duration::from_secs(45);

/// The text of `https://api.github.com/meta`, read by `curl` with no shell and nothing of this
/// process's environment (a clean child: a temporary home, run from `/`), its answer read up to
/// [`MAX_META`] and refused past it.
pub fn fetch_meta() -> Result<String, String> {
    let failed = |why: &str| format!("reading GitHub's host keys from {META_URL} failed: {why}");
    // Test builds only (the container has no GitHub): the named file is the answer.
    #[cfg(feature = "test-github")]
    if let Some(file) = std::env::var_os("FACTORYCTL_TEST_GITHUB_META") {
        return std::fs::read_to_string(&file)
            .map_err(|e| failed(&format!("{}: {e}", file.to_string_lossy())));
    }
    let args: Vec<String> = CURL_ARGS.iter().map(|a| a.to_string()).collect();
    // One byte more than the most allowed, so an answer past it is seen.
    let ran = run_clean(Path::new(CURL), &args, "curl", CURL_TIMEOUT, MAX_META + 1).map_err(
        |e| match e {
            Unfinished::TimedOut(m) | Unfinished::Failed(m) => failed(&m),
        },
    )?;
    answer(ran).map_err(|why| failed(&why))
}

/// `curl`'s answer, from what it printed: refused when it failed, when it is longer than
/// [`MAX_META`], or when it is not UTF-8 (the bytes kept are read lossily, so a `U+FFFD` marks
/// one that was not).
fn answer(ran: Ran) -> Result<String, String> {
    if ran.code != Some(0) {
        let how = ran.code.map_or("curl was killed".to_string(), |c| {
            format!("curl exited {c}")
        });
        return Err(match ran.stderr.trim_end() {
            "" => how,
            said => format!("{how}: {}", crate::service::escape_controls(said)),
        });
    }
    if ran.stdout.len() > MAX_META {
        return Err(format!("the answer is longer than {MAX_META} bytes"));
    }
    if ran.stdout.contains('\u{FFFD}') {
        return Err("the answer is not UTF-8".to_string());
    }
    Ok(ran.stdout)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn curl_reads_no_curlrc() {
        // Only as the first argument does `--disable` take effect.
        assert_eq!(CURL_ARGS.first(), Some(&"--disable"));
        assert_eq!(CURL_ARGS.last(), Some(&META_URL));
    }

    #[test]
    fn curl_by_its_absolute_path() {
        assert_eq!(CURL, "/usr/bin/curl");
        // `--max-filesize` and the cap say the same.
        let at = CURL_ARGS
            .iter()
            .position(|a| *a == "--max-filesize")
            .unwrap();
        assert_eq!(CURL_ARGS[at + 1], MAX_META.to_string());
    }

    fn ran(code: Option<i32>, stdout: &str, stderr: &str) -> Ran {
        Ran {
            code,
            stdout: stdout.to_string(),
            stderr: stderr.to_string(),
        }
    }

    #[test]
    fn an_answer_up_to_the_cap_is_kept() {
        let at_cap = "x".repeat(MAX_META);
        assert_eq!(answer(ran(Some(0), &at_cap, "")).unwrap().len(), MAX_META);
        assert_eq!(answer(ran(Some(0), "{}", "")).unwrap(), "{}");
    }

    #[test]
    fn an_answer_past_the_cap_is_refused() {
        let past = "x".repeat(MAX_META + 1);
        let e = answer(ran(Some(0), &past, "")).unwrap_err();
        assert!(e.contains("longer than"), "{e}");
    }

    #[test]
    fn a_failed_or_odd_answer_is_refused() {
        let e = answer(ran(Some(22), "", "curl: (22) 503\n")).unwrap_err();
        assert_eq!(e, "curl exited 22: curl: (22) 503");
        assert_eq!(answer(ran(None, "", "")).unwrap_err(), "curl was killed");
        let e = answer(ran(Some(0), "{\u{FFFD}}", "")).unwrap_err();
        assert!(e.contains("not UTF-8"), "{e}");
    }
}

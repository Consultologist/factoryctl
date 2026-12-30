//! GitHub's SSH host keys, from its `meta` (0.5.0, #143, #144): read over HTTPS, so a host key
//! is never trusted on first use. The one network read that is not through `gh`: it needs no
//! token.

use serde_json::Value;
use std::process::Command;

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

/// The text of `https://api.github.com/meta`, read by `curl` with no shell and nothing of this
/// process's environment.
pub fn fetch_meta() -> Result<String, String> {
    let failed = |why: &str| format!("reading GitHub's host keys from {META_URL} failed: {why}");
    // Test builds only (the container has no GitHub): the named file is the answer.
    #[cfg(feature = "test-github")]
    if let Some(file) = std::env::var_os("FACTORYCTL_TEST_GITHUB_META") {
        return std::fs::read_to_string(&file)
            .map_err(|e| failed(&format!("{}: {e}", file.to_string_lossy())));
    }
    let out = Command::new("curl")
        .args(CURL_ARGS)
        .env_clear()
        .env("PATH", "/usr/bin:/bin")
        .output()
        .map_err(|e| failed(&format!("curl: {e}")))?;
    if !out.status.success() {
        return Err(failed(String::from_utf8_lossy(&out.stderr).trim_end()));
    }
    String::from_utf8(out.stdout).map_err(|_| failed("the answer is not UTF-8"))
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
}

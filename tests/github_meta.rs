//! GitHub's SSH host keys from `https://api.github.com/meta` (0.5.0, #143, #144) and the build's
//! deploy keys from its config. No test reads the network.

mod common;

use factoryctl::config::{DeployKey, deploy_keys};
use factoryctl::github::meta::known_hosts;

/// GitHub's published host keys (public), as `/meta` gave them on 2026-12-29.
const ED25519: &str =
    "ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIOMqqnkVzrm0SdG6UOoqKLsabgH5C9okWi0dh2l9GKJl";
const ECDSA: &str = "ecdsa-sha2-nistp256 AAAAE2VjZHNhLXNoYTItbmlzdHAyNTYAAAAIbmlzdHAyNTYAAABBBEmKSENjQEezOmxkZMy7opKgwFB9nkt5YRrYMjNuG5N87uRgg6CLrbo5wAdT/y6v0mKV0U2w0WZ2YB/++Tpockg=";
const RSA: &str = "ssh-rsa AAAAB3NzaC1yc2EAAAADAQABAAABgQCj7ndNxQowgcQnjshcLrqPEiiphnt+VTTvDP6mHBL9j1aNUkY4Ue1gvwnGLVlOhGeYrnZaMgRK6+PKCUXaDbC7qtbW8gIkhL7aGCsOr/C56SJMy/BCZfxd1nWzAOxSDPgVsmerOBYfNqltV9/hWCqBywINIR+5dIg6JTJ72pcEpEjcYgXkE2YEFXV1JHnsKgbLWNlhScqb2UmyRkQyytRLtL+38TGxkxCflmO+5Z8CSSNY7GidjMIZ7Q4zMjA2n1nGrlTDkzwDCsw+wqFPGQA179cnfGWOWRVruj16z6XyvxvjJwbz0wQZ75XK5tKSb7FNyeIEs4TT4jk+S4dhPeAUC5y+bDYirYgM4GC7uEnztnZyaVWQ7B381AK4Qdrwt51ZqExKbQpTUNn+EjqoTwvqNj4kqx5QUCI0ThS/YkOxJCXmPUWZbhjpCg56i+2aB6CmK2JGhn57K5mj0MNdBXA4/WnwH6XoPWJzK5Nyu2zB3nAZp+S5hpQs+p1vN1/wsjk=";

/// A meta answer whose `ssh_keys` is `keys`, among other fields as GitHub's has.
fn meta(keys: &[&str]) -> String {
    serde_json::json!({
        "verifiable_password_authentication": false,
        "ssh_key_fingerprints": { "SHA256_RSA": "x" },
        "ssh_keys": keys,
        "hooks": ["192.30.252.0/22"],
    })
    .to_string()
}

/// `json` is refused, the message naming `cause` and saying nothing was written.
fn refused(json: &str, cause: &str) {
    let e = known_hosts(json).expect_err(json);
    assert!(e.contains(cause), "{json}: {e}");
    assert!(e.contains("nothing was written"), "{json}: {e}");
    assert!(!e.contains(['\n', '\t', '\r']), "{json}: {e:?}");
}

#[test]
fn three_keys_three_lines() {
    assert_eq!(
        known_hosts(&meta(&[ED25519, ECDSA, RSA])).unwrap(),
        format!("github.com {ED25519}\ngithub.com {ECDSA}\ngithub.com {RSA}\n")
    );
    // GitHub's order, not ours.
    assert_eq!(
        known_hosts(&meta(&[RSA, ED25519])).unwrap(),
        format!("github.com {RSA}\ngithub.com {ED25519}\n")
    );
}

#[test]
fn not_json_refused() {
    refused("<html>rate limited</html>", "not JSON");
    refused("", "not JSON");
}

#[test]
fn no_ssh_keys_refused() {
    refused(r#"{"hooks": []}"#, "no ssh_keys");
    refused("[]", "no ssh_keys");
}

#[test]
fn ssh_keys_not_list_refused() {
    refused(
        r#"{"ssh_keys": "ssh-ed25519 AAAA"}"#,
        "not a list of strings",
    );
    refused(r#"{"ssh_keys": {}}"#, "not a list of strings");
    refused(r#"{"ssh_keys": [1]}"#, "not a list of strings");
    let json = serde_json::json!({ "ssh_keys": [ED25519, null] }).to_string();
    refused(&json, "not a list of strings");
}

#[test]
fn empty_list_refused() {
    refused(&meta(&[]), "empty");
}

#[test]
fn unknown_type_refused() {
    refused(&meta(&[ED25519, "ssh-dss AAAAB3NzaC1kc3M="]), "ssh-dss");
    refused(&meta(&["AAAAC3Nz"]), "one space");
    refused(&meta(&["@cert-authority AAAA"]), "@cert-authority");
}

#[test]
fn space_in_key_refused() {
    for bad in [
        "ssh-ed25519 AAAA AAAA",
        "ssh-ed25519  AAAA",
        " ssh-ed25519 AAAA",
        "ssh-ed25519 AAAA ",
        "ssh-ed25519\u{a0}AAAA",
    ] {
        refused(&meta(&[bad]), "whitespace");
    }
}

#[test]
fn newline_in_key_refused() {
    for bad in [
        "ssh-ed25519 AAAA\n",
        "ssh-ed25519 AAAA\ngithub.com ssh-ed25519 BBBB",
        "ssh-ed25519 AAAA\r",
    ] {
        refused(&meta(&[bad]), "whitespace");
    }
}

#[test]
fn tab_refused() {
    refused(&meta(&["ssh-ed25519\tAAAA"]), "whitespace");
    refused(&meta(&["ssh-ed25519 AA\tAA"]), "whitespace");
}

#[test]
fn not_base64_refused() {
    for bad in [
        "ssh-ed25519 ",
        "ssh-ed25519 AAA",
        "ssh-ed25519 AAAAA",
        "ssh-ed25519 AA-_",
        "ssh-ed25519 AA=A",
        "ssh-ed25519 A===",
        "ssh-ed25519 ====",
        "ssh-ed25519 AAAA,evil",
        "ssh-ed25519 AAA\0",
    ] {
        refused(&meta(&[bad]), "base64");
    }
}

#[test]
fn deploy_keys_order() {
    let tmp = tempfile::tempdir().unwrap();
    let cfg = common::fixture_build_declared(tmp.path());
    let key = |repository: &str, alias: &str, checkout: &str| DeployKey {
        repository: format!("Consultologist/{repository}"),
        alias: alias.to_string(),
        checkout: format!("/home/builder/Projects/{checkout}"),
    };
    assert_eq!(
        deploy_keys(&cfg),
        [
            key("Consultologist-Blazor", "blazor", "Consultologist-Blazor"),
            key("consultologist-agents", "agents", "consultologist-agents"),
            key(
                "consultologist-package-format",
                "package-format",
                "consultologist-package-format"
            ),
            key(
                "consultologist-provenance",
                "provenance",
                "consultologist-provenance"
            ),
        ]
    );
}

/// `fetch_meta` reads the environment, and a test may not set its own (`set_var` is unsafe), so
/// the test runs itself again as a child with the variable set.
#[cfg(feature = "test-github")]
#[test]
fn fetch_meta_reads_test_file() {
    use factoryctl::github::meta::fetch_meta;
    const CHILD: &str = "FACTORYCTL_TEST_GITHUB_META_CHILD";
    if let Some(want) = std::env::var_os(CHILD) {
        match want.to_str() {
            Some("reads") => assert_eq!(fetch_meta().unwrap(), "the file's text\n"),
            _ => {
                let e = fetch_meta().unwrap_err();
                assert!(e.contains("no-such-meta.json"), "{e}");
            }
        }
        return;
    }
    let tmp = tempfile::tempdir().unwrap();
    let file = tmp.path().join("meta.json");
    std::fs::write(&file, "the file's text\n").unwrap();
    for (want, path) in [
        ("reads", file),
        ("fails", tmp.path().join("no-such-meta.json")),
    ] {
        let out = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "fetch_meta_reads_test_file", "--nocapture"])
            .env(CHILD, want)
            .env("FACTORYCTL_TEST_GITHUB_META", path)
            .output()
            .unwrap();
        let text = String::from_utf8_lossy(&out.stdout);
        assert!(out.status.success() && text.contains("1 passed"), "{text}");
    }
}

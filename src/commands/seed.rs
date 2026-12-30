//! The files `stage config` writes for a build with no template yet (0.5.0, #144): what every
//! template needs, from the build's config, with placeholders the owner fills and the checks
//! refuse until filled.

use crate::config::{BuildConfig, deploy_keys};
use std::path::PathBuf;

/// The seed files of the build `cfg`, each as its path below the template and its text, in a
/// fixed order. `known_hosts` is GitHub's host keys, as `.ssh/known_hosts` holds them
/// ([`crate::github::meta::known_hosts`]).
pub fn seed(cfg: &BuildConfig, known_hosts: &str) -> Vec<(PathBuf, String)> {
    let mut git = "[user]\n\tname = <name>\n\temail = <email>\n\tsigningkey = <signing key>\n\
                   [commit]\n\tgpgsign = true\n"
        .to_string();
    let mut ssh = String::new();
    for key in deploy_keys(cfg) {
        let (alias, repo) = (&key.alias, &key.repository);
        git.push_str(&format!(
            "[url \"git@{alias}:{repo}\"]\n\
             \tinsteadOf = https://github.com/{repo}\n\
             \tinsteadOf = git@github.com:{repo}\n\
             \tinsteadOf = ssh://git@github.com/{repo}\n"
        ));
        ssh.push_str(&format!(
            "Host {alias}\n\tHostName github.com\n\tIdentityFile ~/.ssh/{alias}\n\
             \tIdentitiesOnly yes\n"
        ));
    }
    // The checkout as a JSON string, escaped.
    let checkout = serde_json::Value::from(cfg.checkout.to_string_lossy().as_ref());
    let claude = format!(
        "{{\"hasCompletedOnboarding\":true,\"projects\":{{{checkout}:\
         {{\"hasTrustDialogAccepted\":true}}}}}}\n"
    );
    [
        (".gitconfig", git),
        (".ssh/config", ssh),
        (".ssh/known_hosts", known_hosts.to_string()),
        (".config/gh/config.yml", "git_protocol: ssh\n".to_string()),
        (".claude.json", claude),
        (
            ".claude/settings.json",
            "{\"model\":\"<model>\"}\n".to_string(),
        ),
    ]
    .into_iter()
    .map(|(path, text)| (PathBuf::from(path), text))
    .collect()
}

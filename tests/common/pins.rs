//! What GitHub answers for the gate's last check, the submodule pins (0.3.0, #65, #66): the merge
//! base of a head and the integration branch, the two trees, `.gitmodules` and the comparisons in
//! the content repositories.

use factoryctl::config::BuildConfig;
use factoryctl::github::fake::FakeGh;
use factoryctl::github::{GhError, Method};
use factoryctl::tamper::git_blob_sha;
use serde_json::{Value, json};

/// The merge base of every head and the integration branch in these scripts.
pub const PIN_BASE: &str = "ba5e0000ba5e0000ba5e0000ba5e0000ba5e0000";
/// The integration branch's commit before a merge found afterwards: the merge commit's first parent.
pub const PARENT: &str = "9a4e00009a4e00009a4e00009a4e00009a4e0000";

/// The build repository's integration branch's newest commit in these scripts.
pub const INTEGRATION_HEAD: &str = "1e9a00001e9a00001e9a00001e9a00001e9a0000";
/// A content repository's integration branch's newest commit, when it is not the pin itself.
pub const BRANCH_HEAD: &str = "c0ffee00c0ffee00c0ffee00c0ffee00c0ffee00";

/// `repos/<the build's repository>`.
fn repo(cfg: &BuildConfig) -> String {
    format!("repos/{}", cfg.repository)
}

/// A submodule entry of a tree.
pub fn sub(path: &str, commit: &str) -> Value {
    json!({"path": path, "mode": "160000", "type": "commit", "sha": commit})
}

/// A plain file's entry of a tree, its blob's id from `bytes`.
pub fn file(path: &str, bytes: &[u8]) -> Value {
    json!({"path": path, "mode": "100644", "type": "blob", "sha": git_blob_sha(bytes)})
}

/// Base64 as GitHub's blobs carry it.
pub fn base64(bytes: &[u8]) -> String {
    const ABC: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::new();
    for c in bytes.chunks(3) {
        let n = (0..3).fold(0u32, |n, i| (n << 8) | u32::from(*c.get(i).unwrap_or(&0)));
        for i in 0..4 {
            if i <= c.len() {
                out.push(ABC[(n >> (18 - 6 * i)) as usize & 63] as char);
            } else {
                out.push('=');
            }
        }
    }
    out
}

/// The tree of `commit`, holding `entries`: its commit read, then its tree.
pub fn tree(gh: &mut FakeGh, cfg: &BuildConfig, commit: &str, entries: Vec<Value>) {
    let r = repo(cfg);
    gh.on(
        Method::Get,
        &format!("{r}/git/commits/{commit}"),
        Ok(json!({"sha": commit, "tree": {"sha": format!("tree-{commit}")}, "parents": [{"sha": PARENT}]})),
    );
    gh.on(
        Method::Get,
        &format!("{r}/git/trees/tree-{commit}?recursive=1"),
        Ok(json!({"truncated": false, "tree": entries})),
    );
}

/// `head` and the integration branch meet at [`PIN_BASE`], whose tree is `base`; `head`'s tree is
/// `at_head`, and so is the integration branch's newest commit's ([`INTEGRATION_HEAD`]); every
/// plain file whose bytes are given in `blobs` can be read.
pub fn trees(
    gh: &mut FakeGh,
    cfg: &BuildConfig,
    head: &str,
    base: Vec<Value>,
    at_head: Vec<Value>,
    blobs: &[&[u8]],
) {
    trees_with(gh, cfg, head, base, at_head.clone(), at_head, blobs);
}

/// [`trees`] without the integration branch's newest commit, which is read only when a pin is
/// checked.
pub fn trees_alone(
    gh: &mut FakeGh,
    cfg: &BuildConfig,
    head: &str,
    base: Vec<Value>,
    at_head: Vec<Value>,
) {
    let r = repo(cfg);
    gh.on(
        Method::Get,
        &format!("{r}/compare/{}...{head}?per_page=1", cfg.integration_branch),
        Ok(json!({"merge_base_commit": {"sha": PIN_BASE}})),
    );
    tree(gh, cfg, PIN_BASE, base);
    tree(gh, cfg, head, at_head);
}

/// [`trees`], with the integration branch's newest commit holding `integration`.
pub fn trees_with(
    gh: &mut FakeGh,
    cfg: &BuildConfig,
    head: &str,
    base: Vec<Value>,
    at_head: Vec<Value>,
    integration: Vec<Value>,
    blobs: &[&[u8]],
) {
    let r = repo(cfg);
    branch_at(
        gh,
        &cfg.repository,
        &cfg.integration_branch,
        INTEGRATION_HEAD,
    );
    tree(gh, cfg, INTEGRATION_HEAD, integration);
    gh.on(
        Method::Get,
        &format!("{r}/compare/{}...{head}?per_page=1", cfg.integration_branch),
        Ok(json!({"merge_base_commit": {"sha": PIN_BASE}})),
    );
    tree(gh, cfg, PIN_BASE, base);
    tree(gh, cfg, head, at_head);
    for bytes in blobs {
        gh.on(
            Method::Get,
            &format!("{r}/git/blobs/{}", git_blob_sha(bytes)),
            Ok(json!({"encoding": "base64", "content": base64(bytes)})),
        );
    }
}

/// No submodule at `head` nor at its merge base: the pins' check passes with nothing moved.
pub fn no_pins(gh: &mut FakeGh, cfg: &BuildConfig, head: &str) {
    trees_alone(gh, cfg, head, vec![], vec![]);
}

/// A merge found afterwards (`merge_sha`, of `head`): its first parent [`PARENT`] and `head` meet
/// at [`PIN_BASE`], whose tree is `base`; `head`'s is `at_head`.
pub fn merged(
    gh: &mut FakeGh,
    cfg: &BuildConfig,
    merge_sha: &str,
    head: &str,
    base: Vec<Value>,
    at_head: Vec<Value>,
    blobs: &[&[u8]],
) {
    let r = repo(cfg);
    gh.on(
        Method::Get,
        &format!("{r}/git/commits/{merge_sha}"),
        Ok(json!({"sha": merge_sha, "tree": {"sha": "tree-merge"}, "parents": [{"sha": PARENT}, {"sha": head}]})),
    );
    gh.on(
        Method::Get,
        &format!("{r}/compare/{PARENT}...{head}?per_page=1"),
        Ok(json!({"merge_base_commit": {"sha": PIN_BASE}})),
    );
    trees_alone(gh, cfg, head, base, at_head);
    blob_reads(gh, cfg, blobs);
}

/// The integration branch's newest commit ([`INTEGRATION_HEAD`]) holds `entries`: read when a pin is
/// checked.
pub fn integration(gh: &mut FakeGh, cfg: &BuildConfig, entries: Vec<Value>) {
    branch_at(
        gh,
        &cfg.repository,
        &cfg.integration_branch,
        INTEGRATION_HEAD,
    );
    tree(gh, cfg, INTEGRATION_HEAD, entries);
}

/// Every blob in `blobs` can be read.
pub fn blob_reads(gh: &mut FakeGh, cfg: &BuildConfig, blobs: &[&[u8]]) {
    let r = repo(cfg);
    for bytes in blobs {
        gh.on(
            Method::Get,
            &format!("{r}/git/blobs/{}", git_blob_sha(bytes)),
            Ok(json!({"encoding": "base64", "content": base64(bytes)})),
        );
    }
}

/// A merge found afterwards that moved no pin.
pub fn merged_no_pins(gh: &mut FakeGh, cfg: &BuildConfig, merge_sha: &str, head: &str) {
    merged(gh, cfg, merge_sha, head, vec![], vec![], &[]);
}

/// The comparison `from...to` in content repository `content` (`owner/name`): GitHub's status
/// and `behind_by`, or an error.
pub fn compare(
    gh: &mut FakeGh,
    content: &str,
    from: &str,
    to: &str,
    answer: Result<Value, GhError>,
) {
    gh.on(
        Method::Get,
        &format!("repos/{content}/compare/{from}...{to}?per_page=1"),
        answer,
    );
}

/// A comparison's answer: `status`, and `behind_by`.
pub fn status(status: &str, behind_by: u64) -> Result<Value, GhError> {
    Ok(json!({"status": status, "behind_by": behind_by, "ahead_by": 1}))
}

/// Branch `branch` of repository `repo` (`owner/name`) is at `sha`.
pub fn branch_at(gh: &mut FakeGh, repo: &str, branch: &str, sha: &str) {
    gh.on(
        Method::Get,
        &format!("repos/{repo}/branches/{branch}"),
        Ok(json!({"name": branch, "commit": {"sha": sha}})),
    );
}

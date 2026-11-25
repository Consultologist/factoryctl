//! Sets `FACTORYCTL_COMMIT` and `FACTORYCTL_DATE` for `factoryctl version`: the short commit
//! and the commit's date (not the build time, so a build is reproducible). Both are `unknown`
//! when git or the `.git` folder is missing.

use std::process::Command;

fn git(args: &[&str]) -> String {
    Command::new("git")
        .args(args)
        .output()
        .ok()
        .filter(|o| o.status.success())
        .and_then(|o| String::from_utf8(o.stdout).ok())
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "unknown".to_string())
}

/// The second word of `rustc --version` (cargo sets `RUSTC`), else `unknown`.
fn rustc() -> String {
    let rustc = std::env::var("RUSTC").unwrap_or_else(|_| "rustc".to_string());
    Command::new(rustc)
        .arg("--version")
        .output()
        .ok()
        .filter(|o| o.status.success())
        .and_then(|o| String::from_utf8(o.stdout).ok())
        .and_then(|s| s.split_whitespace().nth(1).map(str::to_string))
        .unwrap_or_else(|| "unknown".to_string())
}

fn main() {
    println!("cargo:rustc-env=FACTORYCTL_RUSTC={}", rustc());
    println!("cargo:rerun-if-changed=.git/HEAD");
    println!("cargo:rerun-if-changed=.git/refs");
    println!(
        "cargo:rustc-env=FACTORYCTL_COMMIT={}",
        git(&["rev-parse", "--short", "HEAD"])
    );
    println!(
        "cargo:rustc-env=FACTORYCTL_DATE={}",
        git(&["log", "-1", "--format=%cs"])
    );
}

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

fn main() {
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

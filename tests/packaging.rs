//! The .deb's files and metadata, read from the repository (no dpkg).

use std::fs;

fn read(path: &str) -> String {
    fs::read_to_string(format!("{}/{path}", env!("CARGO_MANIFEST_DIR"))).unwrap()
}

fn lines(path: &str) -> Vec<String> {
    read(path)
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty() && !l.starts_with('#'))
        .map(String::from)
        .collect()
}

#[test]
fn sysusers_makes_only_the_group() {
    assert_eq!(
        lines("packaging/sysusers.d/factoryctl.conf"),
        ["g factoryctl-drivers -"]
    );
}

#[test]
fn tmpfiles_line() {
    assert_eq!(
        lines("packaging/tmpfiles.d/factoryctl.conf"),
        ["d /etc/factoryctl/credentials :0710 root :factoryctl-drivers -"]
    );
}

#[test]
fn postinst_applies_both() {
    let s = read("packaging/debian/postinst");
    assert!(s.starts_with("#!/bin/sh\n"));
    assert!(s.contains("\nset -e\n"));
    assert!(s.contains("configure)"));
    let a = s.find("systemd-sysusers factoryctl.conf").unwrap();
    let b = s.find("systemd-tmpfiles --create factoryctl.conf").unwrap();
    assert!(a < b, "the group first");
    assert!(s.contains("command -v systemd-sysusers"));
    assert!(s.contains("command -v systemd-tmpfiles"));
    assert!(s.trim_end().ends_with("exit 0"));
}

#[test]
fn postrm_purge_only() {
    let s = read("packaging/debian/postrm");
    assert!(s.starts_with("#!/bin/sh\n"));
    assert!(s.contains("\nset -e\n"));
    assert!(s.contains("/usr/share/debconf/confmodule"));
    assert!(s.contains("db_reset factoryctl/purge-data"));
    assert!(s.contains("db_input high factoryctl/purge-data"));
    assert!(s.contains("pgrep -f '(^|/)factoryctl run '"));
    assert!(s.contains("purge)"));
    for other in ["remove)", "upgrade)", "abort-upgrade)", "failed-upgrade)"] {
        assert!(!s.contains(other), "{other} must not be handled");
    }
    assert!(s.contains(
        "factoryctl: kept /etc/factoryctl, /var/lib/factoryctl and the group factoryctl-drivers."
    ));
    assert!(s.contains(
        "To remove them: sudo rm -r /etc/factoryctl /var/lib/factoryctl && sudo groupdel factoryctl-drivers"
    ));
    assert!(!s.contains("/etc/systemd/system"));
    assert!(
        !std::path::Path::new(&format!(
            "{}/packaging/debian/prerm",
            env!("CARGO_MANIFEST_DIR")
        ))
        .exists()
    );
}

#[test]
fn debconf_template() {
    let s = read("packaging/debian/templates");
    assert!(s.contains("Template: factoryctl/purge-data\n"));
    assert!(s.contains("Type: boolean\n"));
    assert!(s.contains("Default: false\n"));
    assert!(s.contains("/etc/factoryctl"));
    assert!(s.contains("/var/lib/factoryctl"));
}

fn deb() -> toml::Table {
    let t: toml::Table = read("Cargo.toml").parse().unwrap();
    t["package"]["metadata"]["deb"].as_table().unwrap().clone()
}

#[test]
fn deb_metadata() {
    let d = deb();
    for (k, v) in [
        ("depends", "git, gh, openssh-client"),
        ("recommends", "jq"),
        ("section", "admin"),
        ("priority", "optional"),
        ("maintainer-scripts", "packaging/debian/"),
        ("maintainer", "Consultologist <noreply@consultologist.ai>"),
    ] {
        assert_eq!(d[k].as_str().unwrap(), v, "{k}");
    }
    let lf: Vec<&str> = d["license-file"]
        .as_array()
        .unwrap()
        .iter()
        .map(|x| x.as_str().unwrap())
        .collect();
    assert_eq!(lf, ["LICENSE", "0"]);

    let assets: Vec<(String, String, String)> = d["assets"]
        .as_array()
        .unwrap()
        .iter()
        .map(|a| {
            let a = a.as_array().unwrap();
            let s = |i: usize| a[i].as_str().unwrap().to_string();
            (s(0), s(1), s(2))
        })
        .collect();
    let want = [
        ("target/release/factoryctl", "usr/bin/", "755"),
        (
            "packaging/systemd/factoryctl-driver@.service",
            "usr/lib/systemd/user/",
            "644",
        ),
        (
            "packaging/sysusers.d/factoryctl.conf",
            "usr/lib/sysusers.d/factoryctl.conf",
            "644",
        ),
        (
            "packaging/tmpfiles.d/factoryctl.conf",
            "usr/lib/tmpfiles.d/factoryctl.conf",
            "644",
        ),
        ("target/man/*.1", "usr/share/man/man1/", "644"),
        ("README.md", "usr/share/doc/factoryctl/", "644"),
        ("docs/*.md", "usr/share/doc/factoryctl/", "644"),
        (
            "packaging/systemd/factoryctl-session@.socket.in",
            "usr/share/doc/factoryctl/examples/",
            "644",
        ),
        (
            "packaging/systemd/factoryctl-session@.service.in",
            "usr/share/doc/factoryctl/examples/",
            "644",
        ),
        (
            "packaging/examples/README",
            "usr/share/doc/factoryctl/examples/",
            "644",
        ),
        (
            "target/completions/factoryctl.bash",
            "usr/share/bash-completion/completions/factoryctl",
            "644",
        ),
        (
            "target/completions/_factoryctl",
            "usr/share/zsh/vendor-completions/",
            "644",
        ),
        (
            "target/completions/factoryctl.fish",
            "usr/share/fish/vendor_completions.d/",
            "644",
        ),
    ];
    for (s, dest, mode) in want {
        assert!(
            assets.contains(&(s.into(), dest.into(), mode.into())),
            "missing asset {s} -> {dest} {mode}"
        );
    }
    for f in [
        "packaging/systemd/factoryctl-driver@.service",
        "packaging/systemd/factoryctl-session@.socket.in",
        "packaging/systemd/factoryctl-session@.service.in",
        "packaging/examples/README",
    ] {
        assert!(std::path::Path::new(&format!("{}/{f}", env!("CARGO_MANIFEST_DIR"))).exists());
    }
}

#[test]
fn shipped_folders() {
    // cargo-deb 3.8.0 has no empty-folder assets (only files and symlinks), so postinst
    // makes them, before systemd-tmpfiles, only when missing.
    let s = read("packaging/debian/postinst");
    let tmp = s.find("systemd-tmpfiles --create").unwrap();
    for line in [
        "install -d -m 0755 -o root -g root /etc/factoryctl\n",
        "install -d -m 0755 -o root -g root /etc/factoryctl/builds\n",
        "install -d -m 0700 -o root -g root /var/lib/factoryctl\n",
    ] {
        assert!(s.find(line).unwrap() < tmp, "{line}");
    }
}

#[test]
fn license_field() {
    let t: toml::Table = read("Cargo.toml").parse().unwrap();
    assert_eq!(
        t["package"]["license"].as_str().unwrap(),
        "AGPL-3.0-or-later"
    );
}

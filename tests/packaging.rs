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
        [
            "d /etc/factoryctl :0755 root :root -",
            "d /etc/factoryctl/builds :0755 root :root -",
            "d /var/lib/factoryctl :0700 root :root -",
            "d /etc/factoryctl/credentials :0710 root :factoryctl-drivers -",
            "d /etc/factoryctl/claude-code :0755 root :root -",
            "d /run/factoryctl-drivers 1770 root factoryctl-drivers -",
            "f /run/factoryctl-drivers/server.lock 0660 root factoryctl-drivers -",
        ]
    );
    // The server lock's two lines are repaired at every boot and every `--create` (no `:`), and
    // the header says which lines are made once and which are kept as they are.
    let text = read("packaging/tmpfiles.d/factoryctl.conf");
    assert!(
        !text.contains("Created once, never changed after: the folders,"),
        "{text}"
    );
    assert!(text.contains("server lock"), "{text}");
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
    // unguarded: a failure fails the install
    assert!(!s.contains("command -v"));
    assert!(!s.contains("|| true"));
    assert!(!s.contains("install -d"));
    assert!(s.contains(". /usr/share/debconf/confmodule"));
    assert!(s.trim_end().ends_with("exit 0"));
}

#[test]
fn postrm_purge_only() {
    let s = read("packaging/debian/postrm");
    assert!(s.starts_with("#!/bin/sh\n"));
    assert!(s.contains("\nset -e\n"));
    assert!(s.contains("db_fset factoryctl/purge-data seen false"));
    assert!(s.contains("db_input high factoryctl/purge-data"));
    assert!(s.contains("pgrep -x factoryctl"));
    assert!(s.contains("cannot tell whether a build is running"));
    let purge = s.find("purge)").unwrap();
    let source = s.find(". /usr/share/debconf/confmodule").unwrap();
    assert!(purge < source, "confmodule is sourced only inside purge)");
    let pg = s.find("pgrep -x factoryctl").unwrap();
    let rm = s.find("rm -rf").unwrap();
    let gd = s.find("groupdel factoryctl-drivers;").unwrap();
    assert!(
        pg < rm && pg < gd,
        "the running check comes before any removal"
    );
    // debconf's original stdout is the pipe to the frontend: messages go to stderr
    assert!(s.contains("echo \"$@\" >&2"));
    assert!(!s.contains(">&4"));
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
    assert!(s.contains("/etc/factoryctl (the build configs, the tokens and keys)"));
    assert!(s.contains("/var/lib/factoryctl (the baselines)"));
}

fn deb() -> toml::Table {
    let t: toml::Table = read("Cargo.toml").parse().unwrap();
    t["package"]["metadata"]["deb"].as_table().unwrap().clone()
}

#[test]
fn deb_metadata() {
    let d = deb();
    for (k, v) in [
        (
            "depends",
            "$auto, git, gh, openssh-client, procps, systemd, acl, curl, debconf (>= 0.5) | debconf-2.0",
        ),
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
        (
            "packaging/systemd/systemd-journald@factoryctl.socket.d/factoryctl.conf",
            "usr/lib/systemd/system/systemd-journald@factoryctl.socket.d/factoryctl.conf",
            "644",
        ),
        (
            "packaging/systemd/systemd-journald-varlink@factoryctl.socket.d/factoryctl.conf",
            "usr/lib/systemd/system/systemd-journald-varlink@factoryctl.socket.d/factoryctl.conf",
            "644",
        ),
        ("target/man/*.1", "usr/share/man/man1/", "644"),
        ("README.md", "usr/share/doc/factoryctl/", "644"),
        ("docs/*.md", "usr/share/doc/factoryctl/docs/", "644"),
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
        "packaging/systemd/systemd-journald@factoryctl.socket.d/factoryctl.conf",
        "packaging/systemd/systemd-journald-varlink@factoryctl.socket.d/factoryctl.conf",
    ] {
        assert!(std::path::Path::new(&format!("{}/{f}", env!("CARGO_MANIFEST_DIR"))).exists());
    }
}

/// The journal namespace's socket drop-in (0.3.0, #94): root's alone, and kept open.
#[test]
fn journal_socket_drop_in() {
    let s = read("packaging/systemd/systemd-journald@factoryctl.socket.d/factoryctl.conf");
    let lines: Vec<&str> = s
        .lines()
        .filter(|l| !l.starts_with('#') && !l.is_empty())
        .collect();
    assert_eq!(
        lines,
        [
            "[Unit]",
            "StopWhenUnneeded=no",
            "[Socket]",
            "SocketMode=0600"
        ]
    );
}

/// The namespace's varlink socket is another unit's (#130): a drop-in of its own makes it root's
/// alone.
#[test]
fn journal_varlink_socket_drop_in() {
    let s = read("packaging/systemd/systemd-journald-varlink@factoryctl.socket.d/factoryctl.conf");
    let lines: Vec<&str> = s
        .lines()
        .filter(|l| !l.starts_with('#') && !l.is_empty())
        .collect();
    assert_eq!(lines, ["[Socket]", "SocketMode=0600"]);
}

#[test]
fn config_script_loads_debconf() {
    let s = read("packaging/debian/config");
    assert!(s.starts_with("#!/bin/sh\n"));
    assert!(s.contains(". /usr/share/debconf/confmodule"));
}

#[test]
fn license_field() {
    let t: toml::Table = read("Cargo.toml").parse().unwrap();
    assert_eq!(
        t["package"]["license"].as_str().unwrap(),
        "AGPL-3.0-or-later"
    );
}

#[test]
fn changelog_top_version_is_the_cargo_version() {
    let cargo = read("Cargo.toml");
    let version = cargo
        .lines()
        .skip_while(|l| l.trim() != "[package]")
        .find_map(|l| {
            l.strip_prefix("version = \"")?
                .strip_suffix('"')
                .map(String::from)
        })
        .expect("version in Cargo.toml");
    let changelog = read("packaging/changelog");
    let top = changelog.lines().next().unwrap_or("");
    assert!(
        top.starts_with(&format!("factoryctl ({version}-1) ")),
        "packaging/changelog's top entry must be {version}-1, found: {top}"
    );
}

/// From 0.3.0 on, every setting of format 3 acts, so docs/05 has no section of settings that
/// are read but "do nothing yet" (0.3.0 was built in four plans, and `main` read settings plans 2
/// and 3 had not built yet; that section said so until the release). Ruling F23.
#[test]
fn no_do_nothing_yet_section_from_0_3_0() {
    let version = env!("CARGO_PKG_VERSION");
    let parts: Vec<u32> = version
        .split('.')
        .map(|p| p.parse().expect("a numeric version"))
        .collect();
    if (parts[0], parts[1]) < (0, 3) {
        return;
    }
    let docs = read("docs/05-configuration.md");
    for heading in docs.lines().filter(|l| l.starts_with('#')) {
        let h = heading.to_lowercase();
        assert!(
            !(h.contains("do nothing yet") || h.contains("read but do nothing")),
            "docs/05 still has the section {heading:?} at version {version}"
        );
    }
    assert!(
        !docs.contains("Does nothing until"),
        "docs/05 still lists settings that do nothing until a later plan, at version {version}"
    );
}

/// Every `.rs` file under `dir`, recursively.
fn rust_files(dir: &std::path::Path, out: &mut Vec<std::path::PathBuf>) {
    for entry in fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        if path.is_dir() {
            rust_files(&path, out);
        } else if path.extension().is_some_and(|e| e == "rs") {
            out.push(path);
        }
    }
}

/// What factoryctl prints for people (doctor, the driver's stops, the wrapper's lines, the man
/// page, the config's errors) names a design doc by the copy the package installs
/// (`/usr/share/doc/factoryctl/docs/<file>`, as `setup` does), never by a bare `docs/…` path,
/// which exists only in the sources. Comment lines are not printed and are not checked.
#[test]
fn printed_texts_name_docs_by_installed_path() {
    let bare = regex::Regex::new(r"(?:^|[^/\w])docs/(?:\d\d|guard-hook|README)").unwrap();
    let mut files = Vec::new();
    rust_files(
        &std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src"),
        &mut files,
    );
    let mut found = Vec::new();
    for f in files {
        for (n, line) in fs::read_to_string(&f).unwrap().lines().enumerate() {
            let t = line.trim_start();
            // Comments, the build's own reads of a doc, and setup's test's pattern are not texts.
            if t.starts_with("//") || t.contains("include_str!(") || t.contains("Regex::new(") {
                continue;
            }
            if bare.is_match(line) {
                found.push(format!("{}:{}: {t}", f.display(), n + 1));
            }
        }
    }
    assert!(found.is_empty(), "bare docs/ paths:\n{}", found.join("\n"));
}

//! One check of a build's managed settings: `factoryctl::session_settings::check`. The same check
//! runs in `run`, the root step and the wrapper; its rows are here.

use factoryctl::doctor::probe::MAX_SYSTEM_FILE;
use factoryctl::init::settings::merge;
use factoryctl::session_settings::{FileId, SETTINGS_FILE, check, source_dir};
use serde_json::{Value, json};
use std::collections::BTreeSet;
use std::fs;
use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::path::{Path, PathBuf};

fn my_uid() -> u32 {
    nix::unistd::getuid().as_raw()
}

fn chmod(p: &Path, m: u32) {
    fs::set_permissions(p, fs::Permissions::from_mode(m)).unwrap();
}

/// This build's `[guard] plugins`.
fn plugins() -> BTreeSet<String> {
    ["a@m".to_string()].into_iter().collect()
}

/// A right file's text, as `init settings` writes it for [`plugins`].
fn good_text() -> String {
    merge(None, &plugins(), "m39").unwrap()
}

fn good() -> Value {
    serde_json::from_str(&good_text()).unwrap()
}

/// A right tree under `tmp`: `stop/etc/m39/managed-settings.json`, every folder `0755` and the
/// file `0644`, all ours (the tests' stand-in for root). Returns `(stop, dir)`.
fn tree(tmp: &Path) -> (PathBuf, PathBuf) {
    let stop = tmp.join("stop");
    let dir = stop.join("etc/m39");
    fs::create_dir_all(&dir).unwrap();
    for f in [&stop, &stop.join("etc"), &dir] {
        chmod(f, 0o755);
    }
    let file = dir.join(SETTINGS_FILE);
    fs::write(&file, good_text()).unwrap();
    chmod(&file, 0o644);
    (stop, dir)
}

fn write_json(dir: &Path, v: &Value) {
    let file = dir.join(SETTINGS_FILE);
    fs::write(&file, serde_json::to_string_pretty(v).unwrap()).unwrap();
    chmod(&file, 0o644);
}

/// `good()` with `f` applied.
fn edited(dir: &Path, f: impl Fn(&mut Value)) {
    let mut v = good();
    f(&mut v);
    write_json(dir, &v);
}

#[test]
fn source_dir_is_root_slash_build() {
    assert_eq!(
        source_dir(Path::new("/etc/factoryctl/claude-code"), "m39"),
        PathBuf::from("/etc/factoryctl/claude-code/m39")
    );
}

/// Every way the folder or its file can be wrong is a refusal naming the path, and naming why.
#[test]
fn check_refuses() {
    type Spoil = Box<dyn Fn(&Path, &Path)>;
    type Row = (
        &'static str,
        Spoil,
        Option<u32>,
        bool,
        &'static str,
        &'static [&'static str],
    );
    // (name, what to spoil (stop, dir), Some(owner) to check as instead of us, check from the
    // folder itself instead of `stop`, the path named (relative to `stop`), words the error has)
    let file = |d: &Path| d.join(SETTINGS_FILE);
    let mut rows: Vec<Row> = vec![
        (
            "the folder missing",
            Box::new(|_, d| fs::remove_dir_all(d).unwrap()),
            None,
            false,
            "etc/m39",
            &["does not exist"],
        ),
        (
            "the folder a link",
            Box::new(|s, d| {
                let real = s.join("etc/real");
                fs::rename(d, &real).unwrap();
                std::os::unix::fs::symlink(&real, d).unwrap();
            }),
            None,
            false,
            "etc/m39",
            &["is a link"],
        ),
        (
            "the folder a file",
            Box::new(|_, d| {
                fs::remove_dir_all(d).unwrap();
                fs::write(d, "x").unwrap();
            }),
            None,
            false,
            "etc/m39",
            &["is not a folder"],
        ),
        (
            "the folder another owner's",
            Box::new(|_, _| {}),
            Some(my_uid() + 1),
            true,
            "etc/m39",
            &["owned by user id"],
        ),
        (
            "the folder 0775",
            Box::new(|_, d| chmod(d, 0o775)),
            None,
            false,
            "etc/m39",
            &["writable by its group or others", "0775"],
        ),
        (
            "the folder 0700",
            Box::new(|_, d| chmod(d, 0o700)),
            None,
            false,
            "etc/m39",
            &["readable and searchable by others", "0700"],
        ),
        (
            "a folder above a link",
            Box::new(|s, _| {
                let real = s.join("real");
                fs::rename(s.join("etc"), &real).unwrap();
                std::os::unix::fs::symlink(&real, s.join("etc")).unwrap();
            }),
            None,
            false,
            "etc",
            &["is a link"],
        ),
        (
            "a folder above group-writable",
            Box::new(|s, _| chmod(&s.join("etc"), 0o775)),
            None,
            false,
            "etc",
            &["writable by its group or others"],
        ),
        (
            "the file missing",
            Box::new(move |_, d| fs::remove_file(file(d)).unwrap()),
            None,
            false,
            "etc/m39/managed-settings.json",
            &["does not exist"],
        ),
        (
            "the file a link",
            Box::new(move |s, d| {
                let elsewhere = s.join("elsewhere.json");
                fs::rename(file(d), &elsewhere).unwrap();
                std::os::unix::fs::symlink(&elsewhere, file(d)).unwrap();
            }),
            None,
            false,
            "etc/m39/managed-settings.json",
            &["is a link"],
        ),
        (
            "the file a folder",
            Box::new(move |_, d| {
                fs::remove_file(file(d)).unwrap();
                fs::create_dir(file(d)).unwrap();
                chmod(&file(d), 0o755);
            }),
            None,
            false,
            "etc/m39/managed-settings.json",
            &["not a regular file"],
        ),
        (
            "the file a FIFO",
            Box::new(move |_, d| {
                fs::remove_file(file(d)).unwrap();
                nix::unistd::mkfifo(&file(d), nix::sys::stat::Mode::from_bits_truncate(0o644))
                    .unwrap();
                chmod(&file(d), 0o644);
            }),
            None,
            false,
            "etc/m39/managed-settings.json",
            &["not a regular file"],
        ),
        (
            // Refused from the lstat, before any open (which would fail on a socket).
            "the file a socket",
            Box::new(move |_, d| {
                fs::remove_file(file(d)).unwrap();
                drop(std::os::unix::net::UnixListener::bind(file(d)).unwrap());
            }),
            None,
            false,
            "etc/m39/managed-settings.json",
            &["not a regular file"],
        ),
        (
            "the file 0664",
            Box::new(move |_, d| chmod(&file(d), 0o664)),
            None,
            false,
            "etc/m39/managed-settings.json",
            &["writable by its group or others", "0664"],
        ),
        (
            "the file 0600",
            Box::new(move |_, d| chmod(&file(d), 0o600)),
            None,
            false,
            "etc/m39/managed-settings.json",
            &["readable by others", "0600"],
        ),
        (
            "the file too large",
            Box::new(move |_, d| {
                fs::write(file(d), vec![b' '; MAX_SYSTEM_FILE as usize + 1]).unwrap()
            }),
            None,
            false,
            "etc/m39/managed-settings.json",
            &["larger than"],
        ),
        (
            "the file not UTF-8",
            Box::new(move |_, d| fs::write(file(d), [b'{', 0xff, b'}']).unwrap()),
            None,
            false,
            "etc/m39/managed-settings.json",
            &["not text (UTF-8)"],
        ),
        (
            "the file not JSON",
            Box::new(move |_, d| fs::write(file(d), "{ not json").unwrap()),
            None,
            false,
            "etc/m39/managed-settings.json",
            &["not JSON"],
        ),
        (
            "the hook names another build",
            Box::new(|_, d| {
                edited(d, |v| {
                    v["hooks"]["PreToolUse"][0]["hooks"][0]["command"] =
                        json!("/usr/bin/factoryctl guard par")
                })
            }),
            None,
            false,
            "etc/m39/managed-settings.json",
            &[
                "\"/usr/bin/factoryctl guard par\"",
                "\"/usr/bin/factoryctl guard m39\"",
            ],
        ),
        (
            "the hook names no build (0.3.0)",
            Box::new(|_, d| {
                edited(d, |v| {
                    v["hooks"]["PreToolUse"][0]["hooks"][0]["command"] =
                        json!("/usr/bin/factoryctl guard")
                })
            }),
            None,
            false,
            "etc/m39/managed-settings.json",
            &["\"/usr/bin/factoryctl guard m39\""],
        ),
        (
            "no guard hook",
            Box::new(|_, d| edited(d, |v| v["hooks"]["PreToolUse"] = json!([]))),
            None,
            false,
            "etc/m39/managed-settings.json",
            &["/usr/bin/factoryctl guard"],
        ),
        (
            "allowManagedHooksOnly false",
            Box::new(|_, d| edited(d, |v| v["allowManagedHooksOnly"] = json!(false))),
            None,
            false,
            "etc/m39/managed-settings.json",
            &["allowManagedHooksOnly must be true"],
        ),
        (
            "forceRemoteSettingsRefresh missing",
            Box::new(|_, d| {
                edited(d, |v| {
                    v.as_object_mut()
                        .unwrap()
                        .remove("forceRemoteSettingsRefresh");
                })
            }),
            None,
            false,
            "etc/m39/managed-settings.json",
            &["forceRemoteSettingsRefresh must be true"],
        ),
        (
            "another build's plugin enabled",
            Box::new(|_, d| edited(d, |v| v["enabledPlugins"]["other@m"] = json!(true))),
            None,
            false,
            "etc/m39/managed-settings.json",
            &["other@m"],
        ),
        (
            "this build's plugin missing",
            Box::new(|_, d| edited(d, |v| v["enabledPlugins"] = json!({}))),
            None,
            false,
            "etc/m39/managed-settings.json",
            &["missing a@m"],
        ),
        (
            "beside the file, managed-settings.d",
            Box::new(|_, d| {
                fs::create_dir(d.join("managed-settings.d")).unwrap();
                chmod(&d.join("managed-settings.d"), 0o755);
            }),
            None,
            false,
            "etc/m39",
            &["managed-settings.d", "only entry"],
        ),
        (
            "beside the file, managed-mcp.json",
            Box::new(|_, d| fs::write(d.join("managed-mcp.json"), "{}").unwrap()),
            None,
            false,
            "etc/m39",
            &["managed-mcp.json", "only entry"],
        ),
        (
            "beside the file, CLAUDE.md",
            Box::new(|_, d| fs::write(d.join("CLAUDE.md"), "x").unwrap()),
            None,
            false,
            "etc/m39",
            &["CLAUDE.md", "only entry"],
        ),
        (
            "beside the file, .hidden",
            Box::new(|_, d| fs::write(d.join(".hidden"), "").unwrap()),
            None,
            false,
            "etc/m39",
            &[".hidden", "only entry"],
        ),
        (
            "policyHelper, a path",
            Box::new(|_, d| edited(d, |v| v["policyHelper"] = json!("/usr/bin/true"))),
            None,
            false,
            "etc/m39/managed-settings.json",
            &["policyHelper", "replace"],
        ),
        (
            "policyHelper, an object",
            Box::new(|_, d| edited(d, |v| v["policyHelper"] = json!({"path": "/x"}))),
            None,
            false,
            "etc/m39/managed-settings.json",
            &["policyHelper", "replace"],
        ),
        (
            "policyHelper, false",
            Box::new(|_, d| edited(d, |v| v["policyHelper"] = json!(false))),
            None,
            false,
            "etc/m39/managed-settings.json",
            &["policyHelper", "replace"],
        ),
        (
            "another unknown key",
            Box::new(|_, d| edited(d, |v| v["model"] = json!("opus"))),
            None,
            false,
            "etc/m39/managed-settings.json",
            &["\"model\"", "reviewed"],
        ),
        (
            "a second PreToolUse entry",
            Box::new(|_, d| {
                edited(d, |v| {
                    v["hooks"]["PreToolUse"].as_array_mut().unwrap().push(
                        json!({"matcher": "Bash", "hooks": [{"type": "command", "command": "/x"}]}),
                    )
                })
            }),
            None,
            false,
            "etc/m39/managed-settings.json",
            &["hooks.PreToolUse", "only the guard's"],
        ),
        (
            "a second hook in the guard's entry",
            Box::new(|_, d| {
                edited(d, |v| {
                    v["hooks"]["PreToolUse"][0]["hooks"]
                        .as_array_mut()
                        .unwrap()
                        .push(json!({"type": "command", "command": "/x"}))
                })
            }),
            None,
            false,
            "etc/m39/managed-settings.json",
            &["hooks.PreToolUse", "one hook"],
        ),
        (
            "another key in the guard's entry",
            Box::new(|_, d| edited(d, |v| v["hooks"]["PreToolUse"][0]["if"] = json!("x"))),
            None,
            false,
            "etc/m39/managed-settings.json",
            &["hooks.PreToolUse", "\"if\""],
        ),
        (
            "another hook event",
            Box::new(|_, d| {
                edited(
                    d,
                    |v| {
                        v["hooks"]["PostToolUse"] = json!([{"matcher": "*", "hooks": [{"type": "command", "command": "/x"}]}])
                    },
                )
            }),
            None,
            false,
            "etc/m39/managed-settings.json",
            &["hooks.PostToolUse"],
        ),
    ];
    for name in [
        "ANTHROPIC_BASE_URL",
        "ANTHROPIC_AUTH_TOKEN",
        "ANTHROPIC_API_KEY",
        "CLAUDE_CONFIG_DIR",
    ] {
        let words: &'static [&'static str] = Box::leak(Box::new([name, "env"]));
        rows.push((
            "an env name not on the list",
            Box::new(move |_, d| edited(d, |v| v["env"][name] = json!("x"))),
            None,
            false,
            "etc/m39/managed-settings.json",
            words,
        ));
    }
    // Root can make a file another user's; anyone else cannot.
    if my_uid() == 0 {
        rows.push((
            "the file another owner's",
            Box::new(move |_, d| {
                nix::unistd::chown(&file(d), Some(nix::unistd::Uid::from_raw(12345)), None).unwrap()
            }),
            None,
            false,
            "etc/m39/managed-settings.json",
            &["owned by user id 12345"],
        ));
    } else {
        eprintln!("check_refuses: the file's owner row skipped, it needs root to chown");
    }
    let mut bad = Vec::new();
    for (name, spoil, owner, from_dir, named, words) in rows {
        let tmp = tempfile::tempdir().unwrap();
        let (stop, dir) = tree(tmp.path());
        spoil(&stop, &dir);
        let stop_at = if from_dir { dir.clone() } else { stop.clone() };
        let got = check(&dir, owner.unwrap_or(my_uid()), &stop_at, &plugins(), "m39");
        let path = stop.join(named);
        match got {
            Ok(id) => bad.push(format!("{name}: accepted ({id:?})")),
            Err(e) => {
                if !e.contains(&*path.to_string_lossy()) {
                    bad.push(format!("{name}: does not name {}: {e}", path.display()));
                }
                for w in words {
                    if !e.contains(w) {
                        bad.push(format!("{name}: does not say {w:?}: {e}"));
                    }
                }
            }
        }
    }
    assert!(bad.is_empty(), "{bad:#?}");
}

/// `policyHelper` is named on a line of its own, whatever else is wrong.
#[test]
fn policy_helper_on_its_own_line() {
    let tmp = tempfile::tempdir().unwrap();
    let (stop, dir) = tree(tmp.path());
    edited(&dir, |v| {
        v["policyHelper"] = json!("/x");
        v["model"] = json!("opus");
    });
    let e = check(&dir, my_uid(), &stop, &plugins(), "m39").unwrap_err();
    let lines: Vec<&str> = e.lines().filter(|l| l.contains("policyHelper")).collect();
    assert_eq!(lines.len(), 1, "{e}");
    assert!(!lines[0].contains("\"model\""), "{e}");
    assert!(e.lines().any(|l| l.contains("\"model\"")), "{e}");
}

/// The reviewed keys and `env` names, each at its expected value, pass; `disableAllHooks` false
/// and `DISABLE_UPDATES` are allowed.
#[test]
fn reviewed_keys_pass() {
    let tmp = tempfile::tempdir().unwrap();
    let (stop, dir) = tree(tmp.path());
    edited(&dir, |v| {
        v["disableAllHooks"] = json!(false);
        v["env"]["DISABLE_UPDATES"] = json!("1");
    });
    check(&dir, my_uid(), &stop, &plugins(), "m39").unwrap();
}

/// A right file gives the device and inode `stat` gives.
#[test]
fn check_accepts_and_names_the_file() {
    let tmp = tempfile::tempdir().unwrap();
    let (stop, dir) = tree(tmp.path());
    let got = check(&dir, my_uid(), &stop, &plugins(), "m39").unwrap();
    let m = fs::metadata(dir.join(SETTINGS_FILE)).unwrap();
    assert_eq!(
        got,
        FileId {
            dev: m.dev(),
            ino: m.ino()
        }
    );
    // A file replaced by a rename is a different file.
    let new = dir.join("new");
    fs::write(&new, good_text()).unwrap();
    chmod(&new, 0o644);
    fs::rename(&new, dir.join(SETTINGS_FILE)).unwrap();
    assert_ne!(
        check(&dir, my_uid(), &stop, &plugins(), "m39").unwrap(),
        got
    );
}

/// A folder that is not under `stop`, or not an absolute path without `..`, is refused.
#[test]
fn check_refuses_a_folder_outside_stop() {
    let tmp = tempfile::tempdir().unwrap();
    let (stop, dir) = tree(tmp.path());
    let other = tempfile::tempdir().unwrap();
    let e = check(&dir, my_uid(), other.path(), &plugins(), "m39").unwrap_err();
    assert!(e.contains(&*dir.to_string_lossy()), "{e}");
    let e = check(Path::new("etc/m39"), my_uid(), &stop, &plugins(), "m39").unwrap_err();
    assert!(e.contains("etc/m39"), "{e}");
    let e = check(
        &stop.join("etc/../etc/m39"),
        my_uid(),
        &stop,
        &plugins(),
        "m39",
    )
    .unwrap_err();
    assert!(e.contains(".."), "{e}");
}

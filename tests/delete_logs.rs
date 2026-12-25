//! `factoryctl delete logs unlisted|unneeded <build>` (0.3.0, #94): the session logs of areas no
//! longer in `ids` at once, and with `unneeded` also what the limits say now. As the driver user, at
//! a terminal, with no driver running, on confirmation; never a listed area's logs while it is not
//! built; only names factoryctl writes, plain files, no link followed; logged as `logs_removed`.

mod common;

use factoryctl::commands::Env;
use factoryctl::commands::accept::Confirm;
use factoryctl::commands::delete::{Which, built_areas, logs};
use factoryctl::config::BuildConfig;
use factoryctl::driver::ConfigMeta;
use factoryctl::events::{Event, read_events};
use factoryctl::github::fake::FakeGh;
use factoryctl::github::{GhError, GhErrorKind, Method};
use factoryctl::notify::NoNotify;
use factoryctl::state::{RunLock, StatePaths};
use serde_json::{Value, json};
use std::io;
use std::os::unix::fs::{PermissionsExt, symlink};
use std::path::{Path, PathBuf};
use time::OffsetDateTime;
use time::format_description::well_known::Rfc3339;

const DRIVER_UID: u32 = 1001;
const R: &str = "repos/Consultologist/Consultologist-Blazor";

struct Meta {
    current: u32,
}

impl ConfigMeta for Meta {
    fn owner_and_mode(&self, _: &Path) -> io::Result<(u32, u32)> {
        Ok((0, 0o100644))
    }
    fn uid_of(&self, user: &str) -> Option<u32> {
        (user == "driver").then_some(DRIVER_UID)
    }
    fn home_of(&self, _: &str) -> Option<PathBuf> {
        None
    }
    fn current_uid(&self) -> u32 {
        self.current
    }
}

fn now() -> OffsetDateTime {
    OffsetDateTime::parse("2026-12-18T12:00:00Z", &Rfc3339).unwrap()
}

struct Fx {
    tmp: tempfile::TempDir,
    cfg: BuildConfig,
    paths: StatePaths,
    lock_dir: PathBuf,
    meta: Meta,
    tool: PathBuf,
}

impl Fx {
    /// Areas 07 and 08; the tool's config keeps session logs 30 days.
    fn new() -> Fx {
        let tmp = tempfile::tempdir().unwrap();
        let mut cfg = common::fixture_build(tmp.path());
        cfg.areas.ids = vec!["07".into(), "08".into()];
        let paths = StatePaths::for_build(&cfg);
        paths.ensure().unwrap();
        let tool_dir = tmp.path().join("tool/etc");
        std::fs::create_dir_all(&tool_dir).unwrap();
        for d in [tool_dir.parent().unwrap(), &tool_dir] {
            std::fs::set_permissions(d, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        let tool = tool_dir.join("factoryctl.toml");
        let fx = Fx {
            lock_dir: tmp.path().join("run"),
            tmp,
            cfg,
            paths,
            meta: Meta {
                current: DRIVER_UID,
            },
            tool,
        };
        fx.tool_logs("keep_days = 30");
        fx
    }

    fn tool_logs(&self, logs: &str) {
        std::fs::write(
            &self.tool,
            format!("format = 1\n[logs]\n{logs}\n[journal]\nstop_on_write_failure = false\n"),
        )
        .unwrap();
        std::fs::set_permissions(&self.tool, std::fs::Permissions::from_mode(0o644)).unwrap();
    }

    fn env(&self) -> Env<'_> {
        Env {
            cfg: &self.cfg,
            paths: &self.paths,
            meta: &self.meta,
            lock_dir: &self.lock_dir,
            notifier: &NoNotify,
            now: now(),
            server_lock: factoryctl::state::lock::ServerLockAt::installed(),
        }
    }

    /// A session log of `area` started `days` ago, holding `body`.
    fn log(&self, area: &str, days: i64, body: &str) -> PathBuf {
        let p = self
            .paths
            .session_log(area, now() - time::Duration::days(days));
        std::fs::write(&p, body).unwrap();
        p
    }

    /// Runs the command with `answer` typed (`None`: no terminal): its output and result.
    fn delete(
        &self,
        gh: &FakeGh,
        which: Which,
        answer: Option<&str>,
    ) -> (String, Result<(), String>) {
        let mut out = Vec::new();
        let mut err = Vec::new();
        let mut input = answer.unwrap_or("").as_bytes();
        let confirm = match answer {
            Some(_) => Confirm::Ask(&mut input),
            None => Confirm::NoTerminal,
        };
        let got = logs(
            &self.env(),
            gh,
            &self.tool,
            nix::unistd::getuid().as_raw(),
            which,
            confirm,
            &mut out,
            &mut err,
        );
        (String::from_utf8(out).unwrap(), got)
    }

    fn removed(&self) -> Vec<(u64, u64, String)> {
        match read_events(&self.paths.driver_log()) {
            Ok((evs, _)) => evs
                .into_iter()
                .filter_map(|e| match e.event {
                    Event::LogsRemoved {
                        files,
                        bytes,
                        detail,
                    } => Some((files, bytes, detail)),
                    _ => None,
                })
                .collect(),
            Err(_) => vec![],
        }
    }
}

fn issues_path(cfg: &BuildConfig) -> String {
    format!(
        "{R}/issues?labels={}&state=all&per_page=100&page=1",
        cfg.labels.area
    )
}

fn issue(cfg: &BuildConfig, n: u64, area: &str, built: bool) -> Value {
    let mut labels = vec![json!({"name": cfg.labels.area})];
    if built {
        labels.push(json!({"name": cfg.labels.built}));
    }
    json!({"number": n, "title": format!("M39 build, area {area}: the thing"), "labels": labels, "state": "open"})
}

fn closed_pulls(cfg: &BuildConfig, area: &str) -> String {
    format!(
        "{R}/pulls?state=closed&base={}&head=Consultologist%3Am39-area-{area}&per_page=100&page=1",
        cfg.integration_branch
    )
}

/// 07 built (its label, a merged PR), 08 not.
fn github_07_built(cfg: &BuildConfig) -> FakeGh {
    let mut gh = FakeGh::new();
    gh.on(
        Method::Get,
        &issues_path(cfg),
        Ok(json!([
            issue(cfg, 47, "07", true),
            issue(cfg, 48, "08", false)
        ])),
    );
    gh.on(
        Method::Get,
        &closed_pulls(cfg, "07"),
        Ok(json!([{"number": 17, "merged_at": "2026-11-20T10:00:00Z"}])),
    );
    gh
}

fn github_down() -> FakeGh {
    let mut gh = FakeGh::new();
    gh.on(
        Method::Get,
        &format!("{R}/issues?labels=m39-area&state=all&per_page=100&page=1"),
        Err(GhError {
            status: Some(502),
            message: "Bad Gateway".into(),
            kind: GhErrorKind::Other,
        }),
    );
    gh
}

#[test]
fn unlisted_deletes_only_areas_not_in_ids_at_once() {
    let fx = Fx::new();
    let old_07 = fx.log("07", 400, "seven");
    let young_08 = fx.log("08", 1, "eight");
    let young_99 = fx.log("99", 1, "abc");
    let old_gone = fx.log("gone", 400, "hello");
    // A link named as a log of an unlisted area, and a file factoryctl does not name so.
    let outside = fx.tmp.path().join("outside.jsonl");
    std::fs::write(&outside, "keep").unwrap();
    let link = fx.paths.session_log("98", now() - time::Duration::days(2));
    symlink(&outside, &link).unwrap();
    let notes = fx.paths.logs().join("notes.txt");
    std::fs::write(&notes, "x").unwrap();
    // GitHub is not read: nothing is scripted.
    let gh = FakeGh::new();
    let (out, got) = fx.delete(&gh, Which::Unlisted, Some("y\n"));
    assert_eq!(got, Ok(()), "{out}");
    assert!(gh.calls().is_empty(), "{:?}", gh.calls());
    assert!(
        out.contains("area gone (not in the build's config): 1 file, 5 bytes"),
        "{out}"
    );
    assert!(
        out.contains("area 99 (not in the build's config): 1 file, 3 bytes"),
        "{out}"
    );
    assert!(
        out.contains("Delete these 2 files, 8 bytes? [y/N] "),
        "{out}"
    );
    assert!(out.contains("Deleted 2 files, 8 bytes."), "{out}");
    assert!(!young_99.exists() && !old_gone.exists());
    assert!(old_07.exists() && young_08.exists());
    assert!(link.symlink_metadata().is_ok());
    assert_eq!(std::fs::read_to_string(&outside).unwrap(), "keep");
    assert!(notes.exists());
    assert_eq!(fx.removed(), [(2, 8, String::new())]);
}

#[test]
fn unneeded_adds_what_the_limits_say_now() {
    let fx = Fx::new();
    let old_07 = fx.log("07", 40, "seven");
    let young_07 = fx.log("07", 2, "x");
    let old_08 = fx.log("08", 400, "eight");
    let young_99 = fx.log("99", 1, "abc");
    let gh = github_07_built(&fx.cfg);
    let (out, got) = fx.delete(&gh, Which::Unneeded, Some("yes\n"));
    assert_eq!(got, Ok(()), "{out}");
    assert!(out.contains("area 07: 1 file, 5 bytes"), "{out}");
    assert!(
        out.contains("area 99 (not in the build's config): 1 file, 3 bytes"),
        "{out}"
    );
    assert!(!out.contains("area 08"), "{out}");
    assert!(!old_07.exists() && !young_99.exists());
    // The listed unbuilt area's log is kept whatever its age; the young one too.
    assert!(old_08.exists() && young_07.exists());
    assert_eq!(fx.removed(), [(2, 8, String::new())]);
}

/// `0` deletes a built area's logs only once every listed area is built.
#[test]
fn unneeded_with_zero_waits_for_the_whole_build() {
    let fx = Fx::new();
    fx.tool_logs("keep_days = 0");
    let old_07 = fx.log("07", 2, "seven");
    let gh = github_07_built(&fx.cfg);
    let (out, got) = fx.delete(&gh, Which::Unneeded, Some("y\n"));
    assert_eq!(got, Ok(()), "{out}");
    assert!(out.contains("Nothing to delete"), "{out}");
    assert!(old_07.exists());
    // Both built: every log goes.
    let (out, got) = fx.delete(&github_both_built(&fx.cfg), Which::Unneeded, Some("y\n"));
    assert_eq!(got, Ok(()), "{out}");
    assert!(!old_07.exists(), "{out}");
}

fn github_both_built(cfg: &BuildConfig) -> FakeGh {
    let mut gh = FakeGh::new();
    gh.on(
        Method::Get,
        &issues_path(cfg),
        Ok(json!([
            issue(cfg, 47, "07", true),
            issue(cfg, 48, "08", true)
        ])),
    );
    for (area, pr) in [("07", 17), ("08", 18)] {
        gh.on(
            Method::Get,
            &closed_pulls(cfg, area),
            Ok(json!([{"number": pr, "merged_at": "2026-11-20T10:00:00Z"}])),
        );
    }
    gh
}

#[test]
fn unneeded_with_github_unreadable_deletes_nothing_of_a_listed_area() {
    let fx = Fx::new();
    let old_07 = fx.log("07", 400, "seven");
    let young_99 = fx.log("99", 1, "abc");
    let (out, got) = fx.delete(&github_down(), Which::Unneeded, Some("y\n"));
    assert_eq!(got, Ok(()), "{out}");
    assert!(
        out.contains("Which areas are built could not be read")
            && out.contains("no log of an area in the build's config is deleted"),
        "{out}"
    );
    assert!(old_07.exists());
    assert!(!young_99.exists());
    assert_eq!(fx.removed(), [(1, 3, String::new())]);
}

#[test]
fn unneeded_without_the_tool_config_deletes_nothing() {
    let fx = Fx::new();
    std::fs::remove_file(&fx.tool).unwrap();
    let young_99 = fx.log("99", 1, "abc");
    let (out, got) = fx.delete(&github_07_built(&fx.cfg), Which::Unneeded, Some("y\n"));
    let e = got.unwrap_err();
    assert!(
        e.contains("factoryctl's own config cannot be used")
            && e.contains("sudo factoryctl init tool")
            && e.contains("nothing was deleted"),
        "{e}"
    );
    assert!(young_99.exists(), "{out}");
    assert!(fx.removed().is_empty());
    // Ruling R21: a bad line's value is never repeated.
    std::fs::write(&fx.tool, common::tool_toml_with_secret()).unwrap();
    std::fs::set_permissions(&fx.tool, std::fs::Permissions::from_mode(0o644)).unwrap();
    let (out, got) = fx.delete(&github_07_built(&fx.cfg), Which::Unneeded, Some("y\n"));
    let e = got.unwrap_err();
    assert!(
        e.contains("line 4, column 13") && !e.contains(common::SECRET),
        "{e}"
    );
    assert!(!out.contains(common::SECRET), "{out}");
    assert!(young_99.exists());
}

#[test]
fn nothing_to_delete_is_said() {
    let fx = Fx::new();
    let young_07 = fx.log("07", 1, "seven");
    for which in [Which::Unlisted, Which::Unneeded] {
        let (out, got) = fx.delete(&github_07_built(&fx.cfg), which, Some("y\n"));
        assert_eq!(got, Ok(()));
        assert!(out.starts_with("Nothing to delete"), "{out}");
        assert!(!out.contains("[y/N]"), "{out}");
    }
    assert!(young_07.exists());
    assert!(fx.removed().is_empty());
}

/// The answer no, no terminal, a driver running, and another user: nothing changes.
#[test]
fn refusals_change_nothing() {
    for which in [Which::Unlisted, Which::Unneeded] {
        let mut fx = Fx::new();
        let young_99 = fx.log("99", 1, "abc");
        let w = which.word();
        // No.
        let (out, got) = fx.delete(&github_07_built(&fx.cfg), which, Some("n\n"));
        assert_eq!(
            got,
            Err("not deleted: nothing was deleted".to_string()),
            "{out}"
        );
        let (_, got) = fx.delete(&github_07_built(&fx.cfg), which, Some("\n"));
        assert!(got.is_err());
        // No terminal.
        let (out, got) = fx.delete(&github_07_built(&fx.cfg), which, None);
        let e = got.unwrap_err();
        assert!(
            e.contains("only on confirmation at a terminal")
                && e.contains(&format!("factoryctl delete logs {w} m39")),
            "{e}"
        );
        assert!(out.is_empty(), "{out}");
        // A driver running.
        {
            let _held = RunLock::acquire_in(&fx.lock_dir, "m39").unwrap();
            let (out, got) = fx.delete(&github_07_built(&fx.cfg), which, Some("y\n"));
            let e = got.unwrap_err();
            assert!(e.contains("a driver of build m39 is running"), "{e}");
            assert!(out.is_empty(), "{out}");
        }
        // Another user.
        fx.meta.current = 1002;
        let (out, got) = fx.delete(&github_07_built(&fx.cfg), which, Some("y\n"));
        let e = got.unwrap_err();
        assert!(
            e.contains(&format!("sudo -u driver factoryctl delete logs {w} m39")),
            "{e}"
        );
        assert!(out.is_empty(), "{out}");
        assert!(young_99.exists());
        assert!(fx.removed().is_empty());
    }
}

/// A file that cannot be deleted is named, the others go, and the event counts what went.
#[test]
fn a_file_that_cannot_be_deleted_is_named() {
    if nix::unistd::getuid().is_root() {
        return;
    }
    let fx = Fx::new();
    let young_99 = fx.log("99", 1, "abc");
    let logs = fx.paths.logs();
    std::fs::set_permissions(&logs, std::fs::Permissions::from_mode(0o500)).unwrap();
    let (out, got) = fx.delete(&FakeGh::new(), Which::Unlisted, Some("y\n"));
    std::fs::set_permissions(&logs, std::fs::Permissions::from_mode(0o700)).unwrap();
    let e = got.unwrap_err();
    assert!(e.contains("1 file could not be deleted"), "{e}");
    assert!(young_99.exists(), "{out}");
    let removed = fx.removed();
    assert_eq!(removed.len(), 1);
    assert_eq!((removed[0].0, removed[0].1), (0, 0));
    assert!(removed[0].2.contains("could not be deleted"), "{removed:?}");
}

/// Which areas are built: the label with a merged PR behind it; a label alone, several issues or no
/// issue is not built; a read that fails is an error, never "none built".
#[test]
fn built_areas_reads_github() {
    let tmp = tempfile::tempdir().unwrap();
    let mut cfg = common::fixture_build(tmp.path());
    cfg.areas.ids = vec!["07".into(), "08".into(), "09".into(), "10".into()];
    let mut gh = FakeGh::new();
    gh.on(
        Method::Get,
        &issues_path(&cfg),
        Ok(json!([
            issue(&cfg, 47, "07", true),
            issue(&cfg, 48, "08", true),
            issue(&cfg, 49, "09", true),
            issue(&cfg, 59, "09", true)
        ])),
    );
    gh.on(
        Method::Get,
        &closed_pulls(&cfg, "07"),
        Ok(json!([{"number": 17, "merged_at": "2026-11-20T10:00:00Z"}])),
    );
    gh.on(Method::Get, &closed_pulls(&cfg, "08"), Ok(json!([])));
    let built = built_areas(&gh, &cfg).unwrap();
    assert_eq!(built.into_iter().collect::<Vec<_>>(), ["07"]);
    assert!(built_areas(&github_down(), &cfg).is_err());
}

/// Ruling R20: `driver.log`'s size counts toward `max_megabytes`, so a built area's log goes
/// sooner; driver.log itself and an unbuilt listed area's log stay.
#[test]
fn unneeded_counts_driver_log_toward_the_size_limit() {
    let fx = Fx::new();
    fx.tool_logs("max_megabytes = 1");
    let built_07 = fx.log("07", 2, "seven");
    let unbuilt_08 = fx.log("08", 3, "eight");
    let (out, got) = fx.delete(&github_07_built(&fx.cfg), Which::Unneeded, Some("y\n"));
    assert_eq!(got, Ok(()), "{out}");
    assert!(out.starts_with("Nothing to delete"), "{out}");
    std::fs::File::create(fx.paths.driver_log())
        .unwrap()
        .set_len(2 * 1024 * 1024)
        .unwrap();
    let (out, got) = fx.delete(&github_07_built(&fx.cfg), Which::Unneeded, Some("y\n"));
    assert_eq!(got, Ok(()), "{out}");
    assert!(!built_07.exists(), "{out}");
    assert!(unbuilt_08.exists() && fx.paths.driver_log().exists());
}

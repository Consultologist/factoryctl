//! `add area`, `add plan` and `add protected`: the order of the steps, what each refuses with the
//! file untouched, and what each writes. The helper is a stand-in child that holds nothing but
//! answers and waits as the real one does; the real one runs only under root (the container test).

mod common;

use common::{FIXTURE, ScriptedRunner};
use factoryctl::commands::add::{AddCommand, System, may_run, run};
use factoryctl::commands::add_helper::{Answer, Ask, Held, Names, hold};
use factoryctl::config::{Plans, parse_build};
use factoryctl::fingerprint::sha256_hex;
use factoryctl::init::install::{Confirm, Installed, Target};
use factoryctl::session::{Body, SentPlan};
use std::cell::RefCell;
use std::fs;
use std::io::{BufRead, Cursor, Read};
use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant};

const LIST: &str = "/usr/bin/systemctl list-units --state=active,activating,deactivating,reloading \
                    --no-legend --plain factoryctl-session-m39@*.service";
const COMMIT: &str = "c0c0c0c0c0c0c0c0c0c0c0c0c0c0c0c0c0c0c0c0";
const OLD_COMMIT: &str = "d1d1d1d1d1d1d1d1d1d1d1d1d1d1d1d1d1d1d1d1";
const PLAN: &str = "docs/plans/area-02.md";
const TEXT: &str = "# Area 02\n\nDo it: \u{e9}.\n";
const RUNBOOK: &str = "docs/customizable-workflow/package-format-v31/BUILD-RUNBOOK.md";

/// The fixture with the owner filing the issues and writing the plans, `plans` the entries.
fn owners(plans: &str) -> String {
    FIXTURE
        .replace("issues_by = \"session\"", "issues_by = \"owner\"")
        .replace(
            "plans_by = \"session\"\n",
            &format!(
                "plans_by = \"owner\"\nstop_on_plan_change = true\n\n[areas.plans] # approved\n{plans}"
            ),
        )
}

fn entry(area: &str, path: &str, sha256: &str, commit: &str) -> String {
    format!("\"{area}\" = {{ path = \"{path}\", sha256 = \"{sha256}\", commit = \"{commit}\" }}\n")
}

fn area(id: &str) -> AddCommand {
    AddCommand::Area {
        build: "m39".into(),
        id: id.into(),
    }
}

fn plan(area: &str, path: &str) -> AddCommand {
    AddCommand::Plan {
        build: "m39".into(),
        area: area.into(),
        path: path.into(),
    }
}

fn protected(pattern: &str) -> AddCommand {
    AddCommand::Protected {
        build: "m39".into(),
        pattern: pattern.into(),
    }
}

fn read_plan() -> Answer {
    Answer::Plan {
        commit: COMMIT.into(),
        text: TEXT.into(),
    }
}

fn differ(files: &[&str]) -> Answer {
    Answer::Protected {
        differ: files.iter().map(|f| f.to_string()).collect(),
        not_compared: None,
        names: Names::Files,
    }
}

/// Both branches read, no file differing.
fn names(names: Names) -> Answer {
    Answer::Protected {
        differ: vec![],
        not_compared: None,
        names,
    }
}

/// A temporary root with an installed config, and the stand-ins around it.
struct World {
    tmp: tempfile::TempDir,
    runner: ScriptedRunner,
    /// What the helper was asked; empty when it was not started.
    asked: RefCell<Vec<Ask>>,
}

impl World {
    fn new(config: &str) -> World {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().join("etc/factoryctl/builds");
        fs::create_dir_all(&dir).unwrap();
        for d in ["etc", "etc/factoryctl", "etc/factoryctl/builds"] {
            chmod(&tmp.path().join(d), 0o755);
        }
        let mut runner = ScriptedRunner::new();
        runner.answer(LIST, 0, "");
        let w = World {
            tmp,
            runner,
            asked: RefCell::new(Vec::new()),
        };
        w.write(config);
        w
    }

    fn file(&self) -> PathBuf {
        self.tmp.path().join("etc/factoryctl/builds/m39.toml")
    }
    fn write(&self, text: &str) {
        fs::write(self.file(), text).unwrap();
        chmod(&self.file(), 0o644);
    }
    fn text(&self) -> String {
        fs::read_to_string(self.file()).unwrap()
    }
    /// Made by the stand-in helper when its input ends, so when root drops it.
    fn ended(&self) -> PathBuf {
        self.tmp.path().join("helper-ended")
    }

    fn helper(&self, answer: &Answer) -> Result<Held, String> {
        let script = "printf '%s\\n' \"$1\"; cat; echo > \"$2\"";
        hold(
            self.child(script, answer),
            &self.asked.borrow().last().unwrap().clone(),
            Duration::from_secs(20),
        )
    }
    fn child(&self, script: &str, answer: &Answer) -> Command {
        let mut c = Command::new("/usr/bin/sh");
        c.args(["-c", script, "sh", &serde_json::to_string(answer).unwrap()])
            .arg(self.ended())
            .arg(self.tmp.path())
            .process_group(0);
        c
    }

    fn run_with(
        &self,
        cmd: &AddCommand,
        start: &dyn Fn() -> Result<Held, String>,
        confirm: &mut Confirm,
    ) -> (Result<Installed, String>, String) {
        let mut out = Vec::new();
        let r = self.run_to(cmd, start, confirm, &mut out);
        (r, String::from_utf8(out).unwrap())
    }

    fn run_to(
        &self,
        cmd: &AddCommand,
        start: &dyn Fn() -> Result<Held, String>,
        confirm: &mut Confirm,
        out: &mut dyn std::io::Write,
    ) -> Result<Installed, String> {
        let sys = System {
            target: Target {
                base: self.tmp.path(),
                owner: nix::unistd::getuid().as_raw(),
            },
            start: &|cfg, ask| {
                assert_eq!(cfg.driver_user, "driver");
                self.asked.borrow_mut().push(ask.clone());
                start()
            },
            runner: &self.runner,
        };
        run(cmd, &sys, confirm, out)
    }

    /// The command, the question answered with `typed`.
    fn run(
        &self,
        cmd: &AddCommand,
        says: &Answer,
        typed: &str,
    ) -> (Result<Installed, String>, String) {
        self.run_with(
            cmd,
            &|| self.helper(says),
            &mut Confirm::Ask(&mut Cursor::new(typed.as_bytes().to_vec())),
        )
    }

    /// The command is refused with `want` in the reason, the file as it was and the helper gone.
    #[track_caller]
    fn refuses(&self, cmd: &AddCommand, says: &Answer, want: &str) {
        let before = self.text();
        let (r, out) = self.run(cmd, says, "y\n");
        let why = r.unwrap_err();
        assert!(why.contains(want), "{why:?} has no {want:?}");
        assert!(
            why.to_lowercase().contains("nothing was changed"),
            "{why:?} does not say so"
        );
        assert!(!out.contains("[y/N]"), "asked: {out}");
        self.untouched(&before);
    }

    #[track_caller]
    fn untouched(&self, before: &str) {
        assert_eq!(self.text(), before);
        let names: Vec<_> = fs::read_dir(self.file().parent().unwrap())
            .unwrap()
            .map(|e| e.unwrap().file_name())
            .collect();
        assert_eq!(names, ["m39.toml"]);
        assert!(self.ended().exists(), "the helper was not dropped");
    }

    /// The command writes exactly `want`, as the owner's 0644 file, and drops the helper.
    #[track_caller]
    fn writes(&self, cmd: &AddCommand, says: &Answer, want: &str) -> String {
        let (r, out) = self.run(cmd, says, "y\n");
        assert_eq!(r, Ok(Installed::Written), "{out}");
        assert_eq!(self.text(), want);
        let m = fs::symlink_metadata(self.file()).unwrap();
        assert_eq!(m.mode() & 0o7777, 0o644);
        assert_eq!(m.uid(), nix::unistd::getuid().as_raw());
        assert!(self.ended().exists(), "the helper was not dropped");
        out
    }
}

fn chmod(p: &Path, mode: u32) {
    fs::set_permissions(p, fs::Permissions::from_mode(mode)).unwrap();
}

#[track_caller]
fn has(out: &str, wants: &[&str]) {
    for w in wants {
        assert!(out.contains(w), "no {w:?} in:\n{out}");
    }
}

#[test]
fn the_name_then_root_are_checked_first() {
    for (cmd, line) in [
        (
            area("13"),
            "add area must be run as root: sudo factoryctl add area m39 13",
        ),
        (
            plan("13", PLAN),
            "add plan must be run as root: sudo factoryctl add plan m39 13 docs/plans/area-02.md",
        ),
        (
            protected("**/a b/"),
            "add protected must be run as root: sudo factoryctl add protected m39 '**/a b/'",
        ),
        (
            plan("13", "-x.md"),
            "add plan must be run as root: sudo factoryctl add plan m39 -- 13 -x.md",
        ),
    ] {
        assert_eq!(may_run(&cmd, 1000), Err(line.to_string()));
        assert_eq!(may_run(&cmd, 0), Ok(()));
    }
    let bad = AddCommand::Area {
        build: "../x".into(),
        id: "13".into(),
    };
    for uid in [0, 1000] {
        let e = may_run(&bad, uid).unwrap_err();
        assert!(e.contains("not a valid build name"), "{e}");
    }
}

#[test]
fn area_is_added_and_the_next_steps_are_named() {
    let w = World::new(&owners(""));
    let want = owners("").replace("\"13\"]", "\"13\", \"14\"]");
    let out = w.writes(&area("14"), &Answer::Locked, &want);
    assert_eq!(*w.asked.borrow(), [Ask::Lock]);
    has(
        &out,
        &[
            "+ids = [",
            "[y/N]",
            "\"M39 build, area 14: <subject>\"",
            "label m39-area",
            "sudo factoryctl add plan m39 14 <path>",
            RUNBOOK,
        ],
    );
}

/// With the sessions filing the issues and writing the plans, only the runbook is left.
#[test]
fn area_names_only_the_owners_own_steps() {
    let w = World::new(FIXTURE);
    let want = FIXTURE.replace("\"13\"]", "\"13\", \"14\"]");
    let out = w.writes(&area("14"), &Answer::Locked, &want);
    has(&out, &[RUNBOOK]);
    assert!(
        !out.contains("issue in") && !out.contains("add plan"),
        "{out}"
    );
}

/// The comments, a CRLF and a missing last newline stay.
#[test]
fn every_other_byte_stays() {
    let config = format!("{}\r\n# the end", FIXTURE.trim_end());
    let w = World::new(&config);
    let want = config.replace("\"13\"]", "\"13\", \"14\"]");
    w.writes(&area("14"), &Answer::Locked, &want);
}

#[test]
fn area_refused() {
    let w = World::new(FIXTURE);
    for (id, want) in [
        ("13", "already listed"),
        ("a..b", "not allowed"),
        ("", "not allowed"),
    ] {
        w.refuses(&area(id), &Answer::Locked, want);
    }
}

/// A whole file the loader refuses is never written, though the id is fine and the edit exact:
/// here one area's issue title would begin another's.
#[test]
fn a_result_the_loader_refuses_is_not_written() {
    let w = World::new(&FIXTURE.replace("M39 build, area {area}:", "area {area}."));
    w.refuses(&area("13.5"), &Answer::Locked, "issue_title_prefix");
}

#[test]
fn a_held_lock_is_refused_before_anything_else() {
    let w = World::new(FIXTURE);
    let before = w.text();
    let (r, out) = w.run_with(
        &area("14"),
        &|| Err("a driver of build m39 is running".into()),
        &mut Confirm::Ask(&mut Cursor::new(b"y\n".to_vec())),
    );
    assert_eq!(
        r,
        Err("a driver of build m39 is running. Nothing was changed.".into())
    );
    assert_eq!(out, "");
    assert_eq!(w.text(), before);
    assert!(w.runner.calls().is_empty());
}

/// The helper's refusals that say so already say it once.
#[test]
fn a_refusal_by_the_helper_says_once_that_nothing_was_changed() {
    for why in ["no such user. Nothing was changed", "no such user"] {
        let w = World::new(FIXTURE);
        let (r, _) = w.run_with(&area("14"), &|| Err(why.into()), &mut Confirm::NoTerminal);
        assert_eq!(r, Err("no such user. Nothing was changed.".into()));
    }
}

/// A terminal that goes away: `true` from `gone` makes every write fail.
struct Out<'a>(&'a dyn Fn() -> bool);

impl std::io::Write for Out<'_> {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        match (self.0)() {
            true => Err(std::io::ErrorKind::BrokenPipe.into()),
            false => Ok(buf.len()),
        }
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

/// Once the file is written, output that fails is not a refusal; before, it is.
#[test]
fn output_that_fails_is_a_refusal_only_before_the_file_is_written() {
    let w = World::new(FIXTURE);
    let written = || w.text() != FIXTURE;
    let r = w.run_to(
        &area("14"),
        &|| w.helper(&Answer::Locked),
        &mut Confirm::Ask(&mut Cursor::new(b"y\n".to_vec())),
        &mut Out(&written),
    );
    assert_eq!(r, Ok(Installed::Written));
    assert!(written());

    let w = World::new(FIXTURE);
    let r = w.run_to(
        &area("14"),
        &|| w.helper(&Answer::Locked),
        &mut Confirm::Ask(&mut Cursor::new(b"y\n".to_vec())),
        &mut Out(&|| true),
    );
    assert!(r.unwrap_err().contains("Cannot write to the terminal"));
    w.untouched(FIXTURE);
}

#[test]
fn a_live_session_or_an_unclear_systemctl_is_refused() {
    let mut w = World::new(FIXTURE);
    w.runner.answer(
        LIST,
        0,
        "factoryctl-session-m39@3-1-1001.service loaded active running A session\n",
    );
    w.refuses(
        &area("14"),
        &Answer::Locked,
        "factoryctl-session-m39@3-1-1001.service",
    );
    w.runner.answer(LIST, 1, "");
    w.refuses(&area("14"), &Answer::Locked, "cannot be told");
    w.runner.error(LIST, "systemctl did not finish in 15 s");
    w.refuses(&area("14"), &Answer::Locked, "did not finish in 15 s");
}

#[test]
fn no_terminal_is_refused_and_the_answer_no_declines() {
    let w = World::new(FIXTURE);
    let (r, _) = w.run_with(
        &area("14"),
        &|| w.helper(&Answer::Locked),
        &mut Confirm::NoTerminal,
    );
    let e = r.unwrap_err();
    assert!(
        e.contains("no terminal") && e.contains("not written"),
        "{e}"
    );
    w.untouched(FIXTURE);
    for typed in ["n\n", "\n", ""] {
        fs::remove_file(w.ended()).unwrap();
        let (r, out) = w.run(&area("14"), &Answer::Locked, typed);
        assert_eq!(r, Ok(Installed::Declined), "{typed:?}");
        assert!(!out.contains("Next"), "{out}");
        w.untouched(FIXTURE);
    }
}

/// Answers yes, after doing something while the question waits.
struct Meanwhile<'a>(&'a dyn Fn(), Cursor<Vec<u8>>);

impl<'a> Meanwhile<'a> {
    fn new(act: &'a dyn Fn()) -> Meanwhile<'a> {
        Meanwhile(act, Cursor::new(b"y\n".to_vec()))
    }
}

impl Read for Meanwhile<'_> {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        self.1.read(buf)
    }
}

impl BufRead for Meanwhile<'_> {
    fn fill_buf(&mut self) -> std::io::Result<&[u8]> {
        if self.1.position() == 0 {
            (self.0)();
        }
        self.1.fill_buf()
    }
    fn consume(&mut self, n: usize) {
        self.1.consume(n);
    }
}

#[test]
fn changed_while_asking() {
    let w = World::new(FIXTURE);
    let other = FIXTURE.replace("check_minutes = 120", "check_minutes = 90");
    let (r, out) = w.run_with(
        &area("14"),
        &|| w.helper(&Answer::Locked),
        &mut Confirm::Ask(&mut Meanwhile::new(&|| w.write(&other))),
    );
    let e = r.unwrap_err();
    assert!(e.contains("changed") && e.contains("again"), "{e}");
    assert!(out.contains("[y/N]"), "{out}");
    w.untouched(&other);
}

/// The helper ended while the question waited: the lock is free, so nothing is written.
#[test]
fn a_helper_that_ended_while_asking_is_refused() {
    let w = World::new(FIXTURE);
    let go = w.tmp.path().join("go");
    let pid = w.tmp.path().join("pid");
    let script = "echo $$ > \"$3/pid\"; printf '%s\\n' \"$1\"; echo > \"$2\"; \
                  while [ ! -e \"$3/go\" ]; do sleep 0.01; done";
    let end_it = || {
        fs::write(&go, "").unwrap();
        let stat = format!("/proc/{}/stat", fs::read_to_string(&pid).unwrap().trim());
        let start = Instant::now();
        while !fs::read_to_string(&stat).unwrap().contains(") Z ") {
            assert!(start.elapsed() < Duration::from_secs(10));
            std::thread::sleep(Duration::from_millis(5));
        }
    };
    let (r, _) = w.run_with(
        &area("14"),
        &|| {
            hold(
                w.child(script, &Answer::Locked),
                &Ask::Lock,
                Duration::from_secs(20),
            )
        },
        &mut Confirm::Ask(&mut Meanwhile::new(&end_it)),
    );
    let e = r.unwrap_err();
    assert!(e.contains("run lock") && e.contains("not changed"), "{e}");
    w.untouched(FIXTURE);
}

/// The config is read again once the lock is held: a change made before then is kept, and one of
/// what the helper was started from is refused.
#[test]
fn the_config_is_read_again_under_the_lock() {
    let w = World::new(FIXTURE);
    let earlier = FIXTURE.replace("\"13\"]", "\"13\", \"14\"]");
    let (r, _) = w.run_with(
        &area("15"),
        &|| {
            w.write(&earlier);
            w.helper(&Answer::Locked)
        },
        &mut Confirm::Ask(&mut Cursor::new(b"y\n".to_vec())),
    );
    assert_eq!(r, Ok(Installed::Written));
    assert_eq!(w.text(), earlier.replace("\"14\"]", "\"14\", \"15\"]"));

    for (from, to, key) in [
        (
            "driver = { user = \"driver\"",
            "driver = { user = \"driver2\"",
            "accounts.driver",
        ),
        (
            "base_branch = \"main\"",
            "base_branch = \"dev\"",
            "base_branch",
        ),
        (
            "repository = \"Consultologist/Consultologist-Blazor\"",
            "repository = \"Consultologist/Other\"",
            "repository",
        ),
    ] {
        let w = World::new(FIXTURE);
        let other = FIXTURE.replace(from, to);
        assert_ne!(other, FIXTURE);
        let (r, out) = w.run_with(
            &area("14"),
            &|| {
                w.write(&other);
                w.helper(&Answer::Locked)
            },
            &mut Confirm::Ask(&mut Cursor::new(b"y\n".to_vec())),
        );
        let e = r.unwrap_err();
        assert!(e.contains(key) && e.contains("Nothing was changed"), "{e}");
        assert_eq!(out, "");
        w.untouched(&other);
    }
}

#[test]
fn plan_is_added_with_the_hash_of_its_text() {
    let w = World::new(&owners(""));
    let sha = sha256_hex(TEXT.as_bytes());
    let want = owners(&entry("02", PLAN, &sha, COMMIT));
    let out = w.writes(&plan("02", PLAN), &read_plan(), &want);
    assert_eq!(*w.asked.borrow(), [Ask::Plan { path: PLAN.into() }]);
    has(&out, &[&sha, PLAN, COMMIT]);
    assert!(!out.contains("Do it"), "the plan's text was printed: {out}");
    let cfg = parse_build("m39", &w.text(), Path::new("x")).unwrap();
    assert!(
        matches!(cfg.areas.plans, Plans::ByOwner { approved, .. } if approved["02"].sha256 == sha)
    );
}

#[test]
fn plan_replaced_shows_both_hashes() {
    let old_sha = "a".repeat(64);
    let others = entry("01", "docs/plans/area-01.md", &"b".repeat(64), OLD_COMMIT);
    let w = World::new(&owners(&format!(
        "{others}{}",
        entry("02", PLAN, &old_sha, OLD_COMMIT)
    )));
    let sha = sha256_hex(TEXT.as_bytes());
    let want = owners(&format!("{others}{}", entry("02", PLAN, &sha, COMMIT)));
    let out = w.writes(&plan("02", PLAN), &read_plan(), &want);
    has(
        &out,
        &[
            "replaced",
            &format!("old: {PLAN}, SHA-256 {old_sha}"),
            &format!("new: {PLAN}, SHA-256 {sha}"),
        ],
    );
}

/// The pin is the content: the same file with the same content keeps its entry, at the same
/// commit and at a newer one.
#[test]
fn the_same_plan_again_leaves_the_file() {
    let sha = sha256_hex(TEXT.as_bytes());
    for commit in [COMMIT, OLD_COMMIT] {
        let config = owners(&entry("02", PLAN, &sha, commit));
        let w = World::new(&config);
        let ino = fs::metadata(w.file()).unwrap().ino();
        let (r, out) = w.run(&plan("02", PLAN), &read_plan(), "");
        assert_eq!(r, Ok(Installed::Unchanged));
        has(&out, &["already has", "is unchanged"]);
        assert!(!out.contains("[y/N]"), "{out}");
        w.untouched(&config);
        assert_eq!(fs::metadata(w.file()).unwrap().ino(), ino);
    }
}

/// `add plan` measures the request the driver sends (#91), with no rulings:
/// at the limit it is taken, one byte over is refused with both sizes. With less than 32768 bytes
/// left, it says how much the rulings have.
#[test]
fn plan_measured_as_the_request() {
    let body = |len: usize| Body {
        plan: Some(SentPlan {
            path: PLAN.into(),
            sha256: "0".repeat(64),
            text: "x".repeat(len),
            // The longer of the two: the area's first session is sent it.
            changed: false,
        }),
        rulings: vec![],
    };
    let full = 131072 - serde_json::to_vec(&body(0)).unwrap().len();
    let says = |len: usize| Answer::Plan {
        commit: COMMIT.into(),
        text: "x".repeat(len),
    };
    let w = World::new(&owners(""));
    let before = w.text();
    let over = body(full + 1);
    w.refuses(
        &plan("02", PLAN),
        &says(full + 1),
        &format!(
            "{} bytes of JSON",
            serde_json::to_vec(&over.plan).unwrap().len()
        ),
    );
    w.refuses(&plan("02", PLAN), &says(full + 1), "rulings 2,");
    w.refuses(&plan("02", PLAN), &says(full + 1), "131072");
    for (len, left) in [
        (full, Some(0)),
        (full - 32767, Some(32767)),
        (full - 32768, None),
    ] {
        w.write(&before);
        let (r, out) = w.run(&plan("02", PLAN), &says(len), "y\n");
        assert_eq!(r, Ok(Installed::Written), "{out}");
        match left {
            Some(left) => has(
                &out,
                &[&format!("leaves {left} of the 131072 bytes"), "rulings"],
            ),
            None => assert!(!out.contains("131072"), "{out}"),
        }
        assert!(!out.contains("xxxx"), "the plan's text was printed");
    }
    // Said again for the plan the area already has.
    let says = says(full - 1);
    w.write(&before);
    for want in [Installed::Written, Installed::Unchanged] {
        let (r, out) = w.run(&plan("02", PLAN), &says, "y\n");
        assert_eq!(r, Ok(want));
        has(&out, &["leaves 1 of the 131072 bytes"]);
    }
}

#[test]
fn plan_refused() {
    let w = World::new(FIXTURE);
    w.refuses(&plan("02", PLAN), &read_plan(), "plans_by");
    let w = World::new(&owners(&entry(
        "01",
        "docs/plans/area-01.md",
        &"b".repeat(64),
        COMMIT,
    )));
    for (cmd, want) in [
        (plan("14", PLAN), "sudo factoryctl add area m39 14"),
        (plan("02", RUNBOOK), "runbook"),
        (plan("02", "docs/plans/area-01.md"), "area 01's plan"),
        (plan("02", "docs/*.md"), "must name a file"),
    ] {
        w.refuses(&cmd, &read_plan(), want);
    }
    // What the helper refuses is refused in its words, with no question.
    let before = w.text();
    let why = "docs/plans/area-02.md is a symbolic link on main";
    let (r, out) = w.run(&plan("02", PLAN), &Answer::Refused(why.into()), "y\n");
    assert_eq!(r, Err(format!("{why}. Nothing was changed.")));
    assert_eq!(out, "");
    w.untouched(&before);
}

#[test]
fn protected_is_added_and_names_the_files_that_differ() {
    let want = FIXTURE.replace("extra = []", "extra = [\"spec/\"]");
    let w = World::new(FIXTURE);
    let out = w.writes(
        &protected("spec/"),
        &differ(&["spec/a.md", "spec/b.md"]),
        &want,
    );
    assert_eq!(
        *w.asked.borrow(),
        [Ask::Protected {
            pattern: "spec/".into()
        }]
    );
    has(
        &out,
        &[
            "  spec/a.md\n",
            "  spec/b.md\n",
            "expected for a path frozen on m39-build",
        ],
    );

    let w = World::new(FIXTURE);
    let out = w.writes(&protected("spec/"), &differ(&[]), &want);
    has(&out, &["No file it matches differs"]);
    assert!(
        !out.contains("expected") && !out.contains("matches no file"),
        "{out}"
    );

    let w = World::new(FIXTURE);
    let failed = Answer::Protected {
        differ: vec![],
        not_compared: Some("cannot read branch main".into()),
        names: Names::Unread,
    };
    let out = w.writes(&protected("spec/"), &failed, &want);
    has(
        &out,
        &[
            "could not be compared",
            "cannot read branch main",
            "Whether \"spec/\" names a folder, or matches any file, could not be checked",
        ],
    );
    assert!(
        !out.contains("No file it matches") && !out.contains("matches no file"),
        "{out}"
    );

    // Too many files to name: the branches were read, so only the comparison is missing.
    let w = World::new(FIXTURE);
    let many = Answer::Protected {
        differ: vec![],
        not_compared: Some("20000 matching files differ".into()),
        names: Names::Files,
    };
    let out = w.writes(&protected("spec/"), &many, &want);
    has(
        &out,
        &["could not be compared: 20000 matching files differ"],
    );
    assert!(!out.contains("could not be checked"), "{out}");
}

/// A pattern that matches nothing is allowed (the path may come later), and said to be one.
#[test]
fn protected_that_matches_no_file_says_exactly_that() {
    let w = World::new(FIXTURE);
    let out = w.writes(
        &protected("spce/"),
        &names(Names::Nothing),
        &FIXTURE.replace("extra = []", "extra = [\"spce/\"]"),
    );
    has(&out, &["\"spce/\" matches no file on main or on m39-build"]);
    assert!(!out.contains("differs between"), "{out}");
}

/// An approved plan is protected by its entry: the refusal says so, not `[protected] extra`.
#[test]
fn protected_refuses_an_approved_plan() {
    let w = World::new(&owners(&entry(
        "01",
        "docs/plans/area-01.md",
        &"b".repeat(64),
        COMMIT,
    )));
    w.refuses(
        &protected("docs/plans/area-01.md"),
        &differ(&[]),
        "(area 01's approved plan)",
    );
}

/// A folder written without its `/` would protect nothing in it: refused, with the command to run,
/// also when the integration branch could not be read.
#[test]
fn protected_refuses_a_folder_without_its_slash() {
    let w = World::new(FIXTURE);
    for (pattern, want) in [
        (
            "spec",
            "\"spec\" is a folder: write \"spec/\". Run: sudo factoryctl add protected m39 spec/. \
             Nothing was changed.",
        ),
        (
            "**/my spec",
            "\"**/my spec\" is a folder: write \"**/my spec/\". Run: sudo factoryctl add protected \
             m39 '**/my spec/'. Nothing was changed.",
        ),
    ] {
        w.refuses(&protected(pattern), &names(Names::Folder), want);
    }
    let half_read = Answer::Protected {
        differ: vec![],
        not_compared: Some("cannot read branch m39-build".into()),
        names: Names::Folder,
    };
    w.refuses(&protected("spec"), &half_read, "\"spec\" is a folder");
    // What is protected already is said first: with a `/` it would be refused too.
    w.refuses(
        &protected(".github"),
        &names(Names::Folder),
        "already protected by \".github/\"",
    );
}

#[test]
fn protected_names_at_most_fifty_files_and_counts_the_rest() {
    let files: Vec<String> = (0..60).map(|n| format!("spec/{n:02}.md")).collect();
    let files: Vec<&str> = files.iter().map(String::as_str).collect();
    let w = World::new(FIXTURE);
    let (_, out) = w.run(&protected("spec/"), &differ(&files), "n\n");
    has(&out, &["  spec/49.md\n", "  and 10 more\n"]);
    assert!(!out.contains("spec/50.md"), "{out}");
}

#[test]
fn protected_refuses_what_is_protected_already() {
    let w = World::new(&FIXTURE.replace("extra = []", "extra = [\"spec/\"]"));
    for (pattern, by) in [
        (".github/workflows/", "\".github/\" (the fixed set"),
        ("CLAUDE.md", "\"**/CLAUDE.md\" (the fixed set"),
        ("**/CLAUDE.md", "\"**/CLAUDE.md\" (the fixed set"),
        (
            "docs/.claude/settings.json",
            "\"**/.claude/\" (the fixed set",
        ),
        (RUNBOOK, "(the build's runbook)"),
        ("spec/", "\"spec/\" ([protected] extra)"),
        ("spec/a.md", "\"spec/\" ([protected] extra)"),
        ("", "must not be empty"),
        ("a/*.md", "may only use *"),
    ] {
        w.refuses(&protected(pattern), &differ(&[]), by);
    }
}

/// A folder named without its `/` is asked about with its `/` (#90): "spec" written by hand protects
/// a file of that name, not the folder, so the folder is refused as any is; one already covered with
/// its `/` stays "already protected".
#[test]
fn protected_folder_already_named_without_its_slash_is_not_protected() {
    let w = World::new(&FIXTURE.replace("extra = []", "extra = [\"spec\"]"));
    w.refuses(
        &protected("spec"),
        &names(Names::Folder),
        "\"spec\" is a folder: write \"spec/\". Run: sudo factoryctl add protected m39 spec/. \
         Nothing was changed.",
    );
    let w = World::new(&FIXTURE.replace("extra = []", "extra = [\"spec\", \"spec/\"]"));
    w.refuses(
        &protected("spec"),
        &names(Names::Folder),
        "\"spec\" is already protected by \"spec/\" ([protected] extra)",
    );
    // A file of that name is protected by the entry as before.
    let w = World::new(&FIXTURE.replace("extra = []", "extra = [\"spec\"]"));
    w.refuses(
        &protected("spec"),
        &names(Names::Files),
        "\"spec\" is already protected by \"spec\" ([protected] extra)",
    );
    // Not known to be a folder or not: said with the refusal.
    let w = World::new(&FIXTURE.replace("extra = []", "extra = [\"spec\"]"));
    let unread = Answer::Protected {
        differ: vec![],
        not_compared: Some("cannot read branch main".into()),
        names: Names::Unread,
    };
    w.refuses(
        &protected("spec"),
        &unread,
        "\"spec\" is already protected by \"spec\" ([protected] extra) if it is a file; whether \
         it is a folder could not be checked, and a folder is protected only when it is written \
         with a / at its end",
    );
}

/// A pattern that matches nothing protects a folder that comes later only with its `/` (#90).
#[test]
fn protected_that_matches_nothing_says_a_folder_needs_its_slash() {
    let w = World::new(FIXTURE);
    let out = w.writes(
        &protected("spce"),
        &names(Names::Nothing),
        &FIXTURE.replace("extra = []", "extra = [\"spce\"]"),
    );
    has(
        &out,
        &[
            "\"spce\" matches no file on main or on m39-build (or m39-build does not exist yet): \
           check its spelling. It protects a file of that name if one comes later; a folder must \
           be written with a / at its end (spce/).",
        ],
    );
    let w = World::new(FIXTURE);
    let out = w.writes(
        &protected("spce/"),
        &names(Names::Nothing),
        &FIXTURE.replace("extra = []", "extra = [\"spce/\"]"),
    );
    has(
        &out,
        &["check its spelling. It protects the folder if it comes later.\n"],
    );
}

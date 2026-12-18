//! The helper `add` starts as the driver user: what it reads from GitHub, the run lock it holds,
//! and root's side of it with stand-in children. The real privilege drop runs only under root: it
//! is tested in the container.

mod common;

use common::{FakeUsers, healthy_users};
use factoryctl::commands::add_helper::{
    ANSWER_MAX, ANSWER_TIMEOUT, Answer, Ask, Held, Names, answer, helper_command, hold, may_run,
    serve, start, start_with,
};
use factoryctl::config::BuildConfig;
use factoryctl::doctor::drop::driver_env;
use factoryctl::github::fake::FakeGh;
use factoryctl::github::{GhError, GhErrorKind, Method};
use factoryctl::state::RunLock;
use factoryctl::tamper::git_blob_sha;
use serde_json::{Value, json};
use std::cell::Cell;
use std::io::{BufRead, BufReader, Write};
use std::os::unix::net::UnixStream;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant};

const REPO: &str = "Consultologist/Consultologist-Blazor";
const COMMIT: &str = "c0c0c0c0c0c0c0c0c0c0c0c0c0c0c0c0c0c0c0c0";
const PLAN: &str = "docs/plans/area-02.md";
const EXE: &str = "/usr/bin/factoryctl";

fn cfg() -> BuildConfig {
    let tmp = tempfile::tempdir().unwrap();
    common::fixture_build(tmp.path())
}

fn base64(bytes: &[u8]) -> String {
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

fn branch(name: &str) -> String {
    format!("repos/{REPO}/branches/{}", name.replace('/', "%2F"))
}

fn tree(sha: &str) -> String {
    format!("repos/{REPO}/git/trees/{sha}?recursive=1")
}

fn unreachable() -> GhError {
    GhError {
        status: None,
        message: "error connecting to api.github.com".into(),
        kind: GhErrorKind::Unreachable,
    }
}

fn file(path: &str, mode: &str, sha: &str) -> Value {
    let kind = if mode == "160000" { "commit" } else { "blob" };
    json!({ "path": path, "mode": mode, "type": kind, "sha": sha })
}

/// `name`'s head is `COMMIT`, with the tree `sha` holding `files`.
fn on_branch(gh: &mut FakeGh, name: &str, sha: &str, files: Vec<Value>) {
    gh.on(
        Method::Get,
        &branch(name),
        Ok(json!({ "commit": { "sha": COMMIT, "commit": { "tree": { "sha": sha } } } })),
    );
    gh.on(
        Method::Get,
        &tree(sha),
        Ok(json!({ "truncated": false, "tree": files })),
    );
}

/// GitHub with the plan's file holding `bytes` on `main`.
fn with_plan(bytes: &[u8]) -> FakeGh {
    let sha = git_blob_sha(bytes);
    let mut gh = FakeGh::new();
    on_branch(&mut gh, "main", "t1", vec![file(PLAN, "100644", &sha)]);
    gh.on(
        Method::Get,
        &format!("repos/{REPO}/git/blobs/{sha}"),
        Ok(json!({ "encoding": "base64", "content": base64(bytes), "sha": sha })),
    );
    gh
}

fn ask_plan() -> Ask {
    Ask::Plan { path: PLAN.into() }
}

#[track_caller]
fn refused(gh: &FakeGh, path: &str, want: &str) {
    match answer(&Ask::Plan { path: path.into() }, &cfg(), gh) {
        Answer::Refused(why) => assert!(why.contains(want), "{why:?} has no {want:?}"),
        other => panic!("not refused: {other:?}"),
    }
}

#[test]
fn plan_gives_the_text_and_the_commit_of_one_read_of_the_branch() {
    let text = "# Area 02\r\n\nDo \"it\": é.\n";
    let gh = with_plan(text.as_bytes());
    assert_eq!(
        answer(&ask_plan(), &cfg(), &gh),
        Answer::Plan {
            commit: COMMIT.into(),
            text: text.into()
        }
    );
    let paths: Vec<String> = gh.calls().into_iter().map(|c| c.1).collect();
    let blob = format!("repos/{REPO}/git/blobs/{}", git_blob_sha(text.as_bytes()));
    assert_eq!(paths, [branch("main"), tree("t1"), blob]);
}

/// `Debug` gives the length of the plan's text, never the text: in the answer, and in what holds it.
#[test]
fn the_plans_text_is_not_in_debug() {
    let says = Answer::Plan {
        commit: COMMIT.into(),
        text: "SECRET-PLAN".into(),
    };
    let held = held(
        &format!(
            "printf '%s\\n' '{}'; cat",
            serde_json::to_string(&says).unwrap()
        ),
        &ask_plan(),
    );
    assert_eq!(held.answer, says);
    for shown in [format!("{says:?}"), format!("{held:?}")] {
        assert!(!shown.contains("SECRET"), "{shown}");
        assert!(shown.contains(COMMIT), "{shown}");
        assert!(shown.contains("text_bytes: 11"), "{shown}");
    }
}

#[test]
fn plan_not_a_plain_file_is_refused_before_its_content_is_read() {
    for (mode, want) in [
        ("120000", "symbolic link"),
        ("160000", "submodule"),
        ("100664", "unknown mode 100664"),
    ] {
        let mut gh = FakeGh::new();
        on_branch(&mut gh, "main", "t1", vec![file(PLAN, mode, "a1")]);
        refused(&gh, PLAN, want);
        assert_eq!(gh.calls().len(), 2, "{mode}");
    }
    let gh = with_plan(b"x");
    refused(&gh, "docs/plans", "is a folder on main");
    refused(&gh, "docs/plans/area-03.md", "is not found on main");
    refused(&gh, "docs/plan", "is not found on main");
}

#[test]
fn plan_content_that_cannot_be_used_is_refused() {
    refused(&with_plan(b""), PLAN, "is empty");
    refused(&with_plan(b" \n"), PLAN, "is empty");
    refused(&with_plan(b"caf\xe9"), PLAN, "is not UTF-8");

    let sha = git_blob_sha(b"the plan");
    for (blob, want) in [
        (
            json!({ "encoding": "none", "content": "", "size": 2_000_000 }),
            "no readable content",
        ),
        (json!({ "encoding": "base64" }), "no readable content"),
        (
            json!({ "encoding": "base64", "content": "!" }),
            "no readable content",
        ),
        (
            json!({ "encoding": "base64", "content": base64(b"another") }),
            "git hash differs",
        ),
    ] {
        let mut gh = FakeGh::new();
        on_branch(&mut gh, "main", "t1", vec![file(PLAN, "100644", &sha)]);
        gh.on(
            Method::Get,
            &format!("repos/{REPO}/git/blobs/{sha}"),
            Ok(blob),
        );
        refused(&gh, PLAN, want);
    }
}

/// The helper answers with any plan its answer can hold, for root to measure with the request it
/// goes in; a longer one, which no request takes, is refused before the answer is too long.
#[test]
fn plan_too_long_to_answer_is_refused() {
    let fits = "x".repeat(ANSWER_MAX / 2 - 2);
    assert!(matches!(
        answer(&ask_plan(), &cfg(), &with_plan(fits.as_bytes())),
        Answer::Plan { .. }
    ));
    for (text, size) in [
        (format!("{fits}x"), 524_289),
        ("\"x".repeat(200_000), 600_002),
    ] {
        refused(
            &with_plan(text.as_bytes()),
            PLAN,
            &format!("is {size} bytes as JSON, over the 131072 a session request takes"),
        );
    }
}

#[test]
fn plan_with_a_failed_or_unusable_read_is_refused() {
    let mut gh = FakeGh::new();
    gh.on(Method::Get, &branch("main"), Err(unreachable()));
    refused(&gh, PLAN, "error connecting to api.github.com");

    // The blob is not scripted: a 404.
    let mut gh = FakeGh::new();
    on_branch(&mut gh, "main", "t1", vec![file(PLAN, "100644", "a1")]);
    refused(&gh, PLAN, "cannot read docs/plans/area-02.md on main");

    let mut gh = FakeGh::new();
    gh.on(
        Method::Get,
        &branch("main"),
        Ok(json!({ "commit": { "sha": COMMIT, "commit": { "tree": { "sha": "t1" } } } })),
    );
    gh.on(
        Method::Get,
        &tree("t1"),
        Ok(json!({ "truncated": true, "tree": [file(PLAN, "100644", "a1")] })),
    );
    refused(&gh, PLAN, "truncated");

    for sha in [json!(null), json!("abc"), json!(COMMIT.to_uppercase())] {
        let mut gh = FakeGh::new();
        gh.on(
            Method::Get,
            &branch("main"),
            Ok(json!({ "commit": { "sha": sha, "commit": { "tree": { "sha": "t1" } } } })),
        );
        refused(&gh, PLAN, "no commit sha");
    }
}

fn ask_protected(pattern: &str) -> Ask {
    Ask::Protected {
        pattern: pattern.into(),
    }
}

#[test]
fn protected_names_the_matching_files_that_differ() {
    let cfg = cfg();
    let mut gh = FakeGh::new();
    on_branch(
        &mut gh,
        "main",
        "t1",
        vec![
            file("spec/same.md", "100644", "a1"),
            file("spec/edited.md", "100644", "a2"),
            file("spec/mode.sh", "100644", "a3"),
            file("spec/removed.md", "100644", "a4"),
            file("src/other.rs", "100644", "a5"),
        ],
    );
    on_branch(
        &mut gh,
        &cfg.integration_branch,
        "t2",
        vec![
            file("spec/same.md", "100644", "a1"),
            file("spec/edited.md", "100644", "b2"),
            file("spec/mode.sh", "100755", "a3"),
            file("spec/added.md", "100644", "b4"),
            file("src/other.rs", "100644", "b5"),
        ],
    );
    assert_eq!(
        answer(&ask_protected("spec/"), &cfg, &gh),
        Answer::Protected {
            differ: ["added.md", "edited.md", "mode.sh", "removed.md"]
                .map(|f| format!("spec/{f}"))
                .to_vec(),
            not_compared: None,
            names: Names::Files,
        }
    );
    assert!(matches!(
        answer(&ask_protected("spec/*"), &cfg, &gh),
        Answer::Refused(_)
    ));
}

#[test]
fn protected_without_an_integration_branch_gives_none() {
    let mut gh = FakeGh::new();
    on_branch(
        &mut gh,
        "main",
        "t1",
        vec![file("spec/a.md", "100644", "a1")],
    );
    // FakeGh answers the branch that is not scripted with a 404, as GitHub does.
    assert_eq!(
        answer(&ask_protected("spec/"), &cfg(), &gh),
        Answer::Protected {
            differ: vec![],
            not_compared: None,
            names: Names::Files,
        }
    );
    // The base branch alone tells a folder and a pattern that matches nothing.
    for (pattern, want) in [("spec", Names::Folder), ("spec/b.md", Names::Nothing)] {
        assert_eq!(names(&gh, pattern), want, "{pattern}");
    }
}

/// What the helper says `pattern` names.
#[track_caller]
fn names(gh: &FakeGh, pattern: &str) -> Names {
    match answer(&ask_protected(pattern), &cfg(), gh) {
        Answer::Protected { names, .. } => names,
        other => panic!("{other:?}"),
    }
}

/// A folder on either branch is told from a file, and from a pattern that matches nothing.
#[test]
fn protected_says_what_the_pattern_names() {
    let mut gh = FakeGh::new();
    on_branch(
        &mut gh,
        "main",
        "t1",
        vec![
            file("spec/a.md", "100644", "a1"),
            file("both", "100644", "a2"),
            file("a/both/x", "100644", "a3"),
        ],
    );
    on_branch(
        &mut gh,
        &cfg().integration_branch,
        "t2",
        vec![file("docs/frozen/b.md", "100644", "b1")],
    );
    for (pattern, want) in [
        ("spec", Names::Folder),
        ("spec/", Names::Files),
        ("spec/a.md", Names::Files),
        ("docs/frozen", Names::Folder),
        ("docs/frozen/", Names::Files),
        ("**/frozen", Names::Folder),
        ("**/frozen/", Names::Files),
        ("frozen", Names::Nothing),
        ("frozen/", Names::Nothing),
        ("both", Names::Files),
        ("**/both", Names::Folder),
        ("**/a.md", Names::Files),
        ("spce/", Names::Nothing),
    ] {
        assert_eq!(names(&gh, pattern), want, "{pattern}");
    }
}

#[test]
fn protected_with_a_failed_read_says_why_and_is_not_refused() {
    let cfg = cfg();
    let not_compared =
        |gh: &FakeGh, want: &str, what: Names| match answer(&ask_protected("spec/"), &cfg, gh) {
            Answer::Protected {
                differ,
                not_compared: Some(why),
                names,
            } => {
                assert!(differ.is_empty());
                assert_eq!(names, what, "{why}");
                assert!(why.contains(want), "{why:?} has no {want:?}");
            }
            other => panic!("{other:?}"),
        };
    // A 404 for the base branch is not "no integration branch yet".
    not_compared(&FakeGh::new(), "cannot read branch main", Names::Unread);

    let mut gh = FakeGh::new();
    on_branch(
        &mut gh,
        "main",
        "t1",
        vec![file("spec/a.md", "100644", "a1")],
    );
    gh.on(
        Method::Get,
        &branch(&cfg.integration_branch),
        Err(unreachable()),
    );
    not_compared(&gh, "error connecting to api.github.com", Names::Unread);
    // One branch is enough to see a folder.
    assert_eq!(names(&gh, "spec"), Names::Folder);

    // More names than an answer may hold.
    let mut gh = FakeGh::new();
    let many = (0..20_000)
        .map(|i| {
            file(
                &format!("spec/{}{i}", "long-name-".repeat(4)),
                "100644",
                "a1",
            )
        })
        .collect();
    on_branch(&mut gh, "main", "t1", many);
    on_branch(&mut gh, &cfg.integration_branch, "t2", vec![]);
    not_compared(&gh, "20000 matching files differ", Names::Files);
}

#[test]
fn lock_asks_github_nothing() {
    let gh = FakeGh::new();
    assert_eq!(answer(&Ask::Lock, &cfg(), &gh), Answer::Locked);
    assert!(gh.calls().is_empty());
}

#[test]
fn only_the_driver_user_may_run_it() {
    assert!(may_run(1001, 1001, "driver", Some(1001)).is_ok());
    for (uid, euid, driver) in [
        (0, 0, Some(0)),
        (0, 1001, Some(1001)),
        (1001, 0, Some(1001)),
        (1002, 1002, Some(1001)),
        (1001, 1002, Some(1001)),
        (1002, 1001, Some(1001)),
        (1001, 1001, None),
    ] {
        assert!(
            may_run(uid, euid, "driver", driver).is_err(),
            "{uid} {euid} {driver:?}"
        );
    }
}

/// `serve` with nothing to read on its input: the line it wrote, and whether it served.
fn serve_once(lock_dir: &Path) -> (Answer, bool) {
    let mut out = Vec::new();
    let served = serve(
        &Ask::Lock,
        &cfg(),
        &FakeGh::new(),
        1001,
        lock_dir,
        &mut out,
        &mut std::io::empty(),
    )
    .unwrap();
    let text = String::from_utf8(out).unwrap();
    assert_eq!(text.matches('\n').count(), 1, "{text:?}");
    (serde_json::from_str(&text).unwrap(), served)
}

#[test]
fn serve_holds_the_lock_until_its_input_ends() {
    let run = tempfile::tempdir().unwrap();
    let dir = run.path().join("factoryctl");
    let held = || RunLock::is_held_in(&dir, "m39").unwrap();
    let (mut parent, child) = UnixStream::pair().unwrap();
    std::thread::scope(|s| {
        let dir = &dir;
        let serving = s.spawn(move || {
            let mut input = child.try_clone().unwrap();
            let mut out = child;
            serve(
                &Ask::Lock,
                &cfg(),
                &FakeGh::new(),
                1001,
                dir,
                &mut out,
                &mut input,
            )
        });
        let mut line = String::new();
        BufReader::new(parent.try_clone().unwrap())
            .read_line(&mut line)
            .unwrap();
        assert_eq!(line, "\"locked\"\n");
        assert!(held());
        // What is sent means nothing.
        parent.write_all(b"quit\n").unwrap();
        std::thread::sleep(Duration::from_millis(50));
        assert!(held());
        parent.shutdown(std::net::Shutdown::Write).unwrap();
        assert!(serving.join().unwrap().unwrap());
    });
    assert!(!held());
}

#[test]
fn serve_refuses_when_a_driver_holds_the_lock() {
    let run = tempfile::tempdir().unwrap();
    let dir = run.path().join("factoryctl");
    let _driver = RunLock::acquire_in(&dir, "m39").unwrap();
    let (said, served) = serve_once(&dir);
    assert!(!served);
    match said {
        Answer::Refused(why) => assert!(why.contains("a driver of build m39 is running"), "{why}"),
        other => panic!("{other:?}"),
    }
}

#[test]
fn serve_refuses_without_the_runtime_folder() {
    let run = tempfile::tempdir().unwrap();
    let missing = run.path().join("1001");
    let (said, served) = serve_once(&missing.join("factoryctl"));
    assert!(!served);
    match said {
        Answer::Refused(why) => assert!(why.contains("enable-linger driver"), "{why}"),
        other => panic!("{other:?}"),
    }
    assert!(!missing.exists());
}

/// A stand-in child (no drop: that needs root) in its own process group, as `setsid` makes it.
fn stand_in(script: &str) -> Command {
    let mut c = Command::new("/usr/bin/sh");
    c.args(["-c", script]).process_group(0);
    c
}

const LIMIT: Duration = Duration::from_secs(20);

#[track_caller]
fn held(script: &str, ask: &Ask) -> Held {
    hold(stand_in(script), ask, LIMIT).unwrap()
}

#[track_caller]
fn fails(script: &str, ask: &Ask, want: &str) {
    let err = hold(stand_in(script), ask, LIMIT).unwrap_err();
    assert!(err.contains(want), "{script}: {err:?} has no {want:?}");
}

/// Waits for `pid` (as a script wrote it) to be gone.
fn gone(pid_file: &Path) {
    let pid = std::fs::read_to_string(pid_file).unwrap();
    let proc = Path::new("/proc").join(pid.trim());
    let start = Instant::now();
    while proc.exists() {
        assert!(
            start.elapsed() < Duration::from_secs(10),
            "{pid} still runs"
        );
        std::thread::sleep(Duration::from_millis(10));
    }
}

#[test]
fn dropping_held_ends_the_input_and_the_child_exits_by_itself() {
    let tmp = tempfile::tempdir().unwrap();
    let mark = tmp.path().join("ended");
    let h = held(
        &format!("echo '\"locked\"'; cat; echo > '{}'", mark.display()),
        &Ask::Lock,
    );
    assert_eq!(h.answer, Answer::Locked);
    h.still_held().unwrap();
    assert!(!mark.exists());
    drop(h);
    assert!(mark.exists(), "killed before it could exit");
}

#[test]
fn dropping_held_kills_a_child_that_does_not_end() {
    let tmp = tempfile::tempdir().unwrap();
    let pids = ["child", "grandchild"].map(|f| tmp.path().join(f));
    let h = held(
        &format!(
            "echo $$ > '{}'; sleep 60 & echo $! > '{}'; echo '\"locked\"'; sleep 60",
            pids[0].display(),
            pids[1].display()
        ),
        &Ask::Lock,
    );
    let start = Instant::now();
    drop(h);
    assert!(start.elapsed() < Duration::from_secs(10));
    pids.iter().for_each(|p| gone(p));
}

#[test]
fn a_child_that_ends_after_its_answer_no_longer_holds_the_lock() {
    let start = Instant::now();
    // The end may be seen at once, or by a later look.
    let err = match hold(stand_in("echo '\"locked\"'"), &Ask::Lock, LIMIT) {
        Err(e) => e,
        Ok(h) => loop {
            if let Err(e) = h.still_held() {
                break e;
            }
            assert!(start.elapsed() < LIMIT);
            std::thread::sleep(Duration::from_millis(10));
        },
    };
    assert!(err.contains("has ended"), "{err}");
}

#[test]
fn a_child_without_a_whole_answer_is_an_error() {
    fails("exit 3", &Ask::Lock, "exit status: 3");
    fails("printf '\"locked\"'", &Ask::Lock, "without an answer");
    fails(
        "printf 'bad \\033[31m thing\\n' >&2; exit 2",
        &Ask::Lock,
        "bad \\x1b[31m thing",
    );
    let err = hold(Command::new("/nonexistent/factoryctl"), &Ask::Lock, LIMIT).unwrap_err();
    assert!(err.contains("could not be started"), "{err}");
}

#[test]
fn a_child_that_says_too_much_is_killed() {
    let tmp = tempfile::tempdir().unwrap();
    let pid = tmp.path().join("pid");
    let say = |what: &str| format!("echo $$ > '{}'; {what}; exec sleep 60", pid.display());
    fails(
        &say(&format!("head -c {} /dev/zero", ANSWER_MAX + 1)),
        &Ask::Lock,
        "more than one line",
    );
    gone(&pid);
    fails(
        &say("printf '\"locked\"\\n\"locked\"\\n'"),
        &Ask::Lock,
        "more than one line",
    );
    gone(&pid);
}

#[test]
fn a_child_past_its_time_is_killed() {
    let tmp = tempfile::tempdir().unwrap();
    let pid = tmp.path().join("pid");
    let start = Instant::now();
    let err = hold(
        stand_in(&format!("echo $$ > '{}'; sleep 60", pid.display())),
        &Ask::Lock,
        Duration::from_secs(1),
    )
    .unwrap_err();
    assert!(err.contains("no answer in 1 s"), "{err}");
    assert!(start.elapsed() < Duration::from_secs(10));
    gone(&pid);
    assert_eq!(ANSWER_TIMEOUT, Duration::from_secs(60));
    assert_eq!(ANSWER_MAX, 1 << 20);
}

#[test]
fn the_answer_is_read_strictly() {
    let say = |line: &str| format!("printf '%s\\n' '{line}'; cat");
    let plan = |fields: &str| say(&format!("{{\"plan\":{{{fields}}}}}"));
    let ok = format!("\"commit\":\"{COMMIT}\",\"text\":\"a\\nb\"");
    assert_eq!(
        held(&plan(&ok), &ask_plan()).answer,
        Answer::Plan {
            commit: COMMIT.into(),
            text: "a\nb".into()
        }
    );
    for bad in [
        plan(&format!("{ok},\"sha256\":\"x\"")),
        plan("\"text\":\"a\""),
        say("locked"),
        say("\"held\""),
        say("\"locked\" \"locked\""),
        say("{\"locked\":null,\"refused\":\"x\"}"),
    ] {
        fails(&bad, &ask_plan(), "cannot be understood");
    }
    fails(
        &say("{\"protected\":{\"differ\":[]}}"),
        &ask_protected("a"),
        "cannot be understood",
    );
    fails(
        &say("{\"protected\":{\"differ\":[],\"not_compared\":null}}"),
        &ask_protected("a"),
        "cannot be understood",
    );
    fails(&say("\"locked\""), &ask_plan(), "another question");
    fails(&plan(&ok), &Ask::Lock, "another question");
    fails(
        &plan("\"commit\":\"main\",\"text\":\"a\""),
        &ask_plan(),
        "no commit",
    );
    fails(
        &plan(&format!("\"commit\":\"{COMMIT}\",\"text\":\"\"")),
        &ask_plan(),
        "is empty",
    );
}

#[test]
fn what_is_shown_is_escaped() {
    let say = |line: &str| format!("printf '%s\\n' '{line}'; cat");
    let err = hold(
        stand_in(&say("{\"refused\":\"no\\u001b[2J\"}")),
        &Ask::Lock,
        LIMIT,
    )
    .unwrap_err();
    assert_eq!(err, "no\\x1b[2J");
    let h = held(
        &say(
            "{\"protected\":{\"differ\":[\"a\\u001b\"],\"not_compared\":\"b\\n\",\"names\":\"unread\"}}",
        ),
        &ask_protected("a"),
    );
    assert_eq!(
        h.answer,
        Answer::Protected {
            differ: vec!["a\\x1b".into()],
            not_compared: Some("b\\x0a".into()),
            names: Names::Unread,
        }
    );
    // The helper's words are raw text: a backslash is escaped, so `\x0a` written out never reads
    // as an escaped line break.
    let err = hold(
        stand_in(&say("{\"refused\":\"no\\\\x0a\"}")),
        &Ask::Lock,
        LIMIT,
    )
    .unwrap_err();
    assert_eq!(err, "no\\x5cx0a");
    let h = held(
        &say(
            "{\"protected\":{\"differ\":[\"a\\\\x1b\"],\"not_compared\":\"b\\\\\",\"names\":\"unread\"}}",
        ),
        &ask_protected("a"),
    );
    assert_eq!(
        h.answer,
        Answer::Protected {
            differ: vec!["a\\x5cx1b".into()],
            not_compared: Some("b\\x5c".into()),
            names: Names::Unread,
        }
    );
}

#[test]
fn helper_command_is_clean_and_a_value_is_never_a_flag() {
    let driver = healthy_users().users[0].clone();
    for (ask, want) in [
        (Ask::Lock, vec!["lock"]),
        (
            Ask::Plan {
                path: "--help".into(),
            },
            vec!["plan", "--", "--help"],
        ),
        (ask_protected("docs/"), vec!["protected", "--", "docs/"]),
    ] {
        let cmd = helper_command(Path::new(EXE), "m39", &ask, &driver);
        let args: Vec<_> = cmd.get_args().map(|a| a.to_str().unwrap()).collect();
        assert_eq!(args, [vec!["add-helper", "m39"], want].concat());
        let mut env: Vec<(String, String)> = cmd
            .get_envs()
            .map(|(k, v)| {
                let v = v.expect("set, not removed");
                (
                    k.to_str().unwrap().to_string(),
                    v.to_str().unwrap().to_string(),
                )
            })
            .collect();
        let mut want = driver_env(&driver);
        env.sort();
        want.sort();
        assert_eq!(env, want);
        assert_eq!(cmd.get_current_dir(), Some(Path::new("/home/driver")));
    }
}

/// `start_with` refused before anything was spawned.
#[track_caller]
fn not_started(users: &FakeUsers, exe: Result<&Path, &str>, want: &str) {
    let spawned = Cell::new(false);
    let err = start_with(&cfg(), &Ask::Lock, users, exe, &|_| {
        spawned.set(true);
        Err("spawned".into())
    })
    .unwrap_err();
    assert!(err.contains(want), "{err:?} has no {want:?}");
    assert!(err.ends_with(". Nothing was changed"), "{err}");
    assert!(!spawned.get());
}

#[test]
fn start_refuses_before_it_spawns() {
    let exe = Ok(Path::new(EXE));
    let mut users = healthy_users();
    users.users.retain(|u| u.name != "driver");
    not_started(&users, exe, "there is no user driver");

    let mut users = healthy_users();
    users.users[0].uid = 0;
    not_started(&users, exe, "uid/gid 0");

    let mut users = healthy_users();
    users.groups.push(("root".into(), 0, vec!["driver".into()]));
    not_started(&users, exe, "root group");

    let mut users = healthy_users();
    users.groups.retain(|g| g.0 != "factoryctl-drivers");
    not_started(&users, exe, "no group factoryctl-drivers");

    let mut users = healthy_users();
    users.groups[2].2.clear();
    not_started(&users, exe, "driver is not in factoryctl-drivers");

    not_started(
        &healthy_users(),
        Err("the tool /x is not root's"),
        "the tool /x is not root's",
    );
    // The test's own binary is not root's: the real `start` stops at the same check.
    if !nix::unistd::getuid().is_root() {
        let err = start(&cfg(), &Ask::Lock, &healthy_users()).unwrap_err();
        assert!(err.contains("Install factoryctl root-owned"), "{err}");
    }
}

/// Without root the drop's `setgroups` is refused, so a command that starts was given no drop.
#[test]
fn start_installs_the_drop() {
    if nix::unistd::getuid().is_root() {
        return;
    }
    let seen = Cell::new(None);
    let err = start_with(
        &cfg(),
        &Ask::Lock,
        &healthy_users(),
        Ok(Path::new("/usr/bin/true")),
        &|mut c| {
            // The fixture's home is not there.
            let end = c.current_dir("/").spawn().map(|mut child| child.wait());
            seen.set(end.err().map(|e| e.kind()));
            Err("looked".into())
        },
    )
    .unwrap_err();
    assert_eq!(err, "looked");
    assert_eq!(seen.get(), Some(std::io::ErrorKind::PermissionDenied));
}

#[test]
fn start_spawns_the_helper() {
    let ran = Cell::new(PathBuf::new());
    let held = start_with(
        &cfg(),
        &Ask::Lock,
        &healthy_users(),
        Ok(Path::new(EXE)),
        &|c| {
            ran.set(c.get_program().into());
            hold(stand_in("echo '\"locked\"'; cat"), &Ask::Lock, LIMIT)
        },
    )
    .unwrap();
    assert_eq!(ran.take(), Path::new(EXE));
    assert_eq!(held.answer, Answer::Locked);
}

/// The binary itself: hidden from the help, and it refuses whoever runs the tests (root, or a
/// user who is not the driver of a build that is not there) with one line and exit 1.
#[test]
fn the_binary_refuses_and_is_hidden() {
    let bin = || Command::new(env!("CARGO_BIN_EXE_factoryctl"));
    for args in [
        &["lock"][..],
        &["plan", "--", "--help"],
        &["protected", "--", "-x"],
    ] {
        let out = bin()
            .args(["add-helper", "no-such-build"])
            .args(args)
            .output()
            .unwrap();
        assert_eq!(out.status.code(), Some(1), "{args:?}: {out:?}");
        let said: Answer = serde_json::from_slice(&out.stdout).unwrap();
        assert!(matches!(said, Answer::Refused(_)), "{said:?}");
    }
    let out = bin()
        .args(["add-helper", "no-such-build"])
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(2));
    let help = bin().arg("--help").output().unwrap();
    assert!(!String::from_utf8_lossy(&help.stdout).contains("add-helper"));
}

//! `doctor`'s rows of the settings that act from 0.3.0: `plans` (`plans_by = "owner"`), `area issues`
//! (`issues_by = "owner"`) and `base changes` (`stop_on_base_change = true`), against a scripted
//! `FakeGh`. Each row is there only when its setting asks for it; each read that fails is a `✗`.

mod common;

use std::path::Path;

use factoryctl::commands::{ColorChoice, Style};
use factoryctl::config::{BuildConfig, parse_build};
use factoryctl::doctor::areas::rows;
use factoryctl::doctor::report::Report;
use factoryctl::fingerprint::sha256_hex;
use factoryctl::github::fake::FakeGh;
use factoryctl::github::{GhError, GhErrorKind, Method};
use factoryctl::session::MAX_BODY;
use factoryctl::tamper::git_blob_sha;
use serde_json::{Value, json};

const R: &str = "repos/Consultologist/Consultologist-Blazor";
const PAGE: &str = "per_page=100&page=1";
const BASE_AT: &str = "b00000000000000000000000000000000000000b";
const BUILD_AT: &str = "c00000000000000000000000000000000000000c";
const MET_AT: &str = "d00000000000000000000000000000000000000d";
const PIN: &str = "e00000000000000000000000000000000000000e";
const TEXT: &str = "# Area 01\n\nDo it.\n";

/// The fixture with three areas, `issues_by` as given, `plans` the `[areas.plans]` entries (`None`:
/// `plans_by = "session"`), and `stop_on_base_change` as given.
fn config(issues_by: &str, plans: Option<&str>, stop_on_base_change: bool) -> BuildConfig {
    let mut text = common::FIXTURE
        .replace(
            "ids = [\"00\", \"01\", \"02\", \"03\", \"04\", \"05\", \"06\", \"07\", \"08\", \"09\", \
             \"10\", \"11\", \"12\", \"13\"]",
            "ids = [\"00\", \"01\", \"02\"]",
        )
        .replace(
            "issues_by = \"session\"",
            &format!("issues_by = \"{issues_by}\""),
        )
        .replace(
            "stop_on_base_change = true",
            &format!("stop_on_base_change = {stop_on_base_change}"),
        );
    if let Some(plans) = plans {
        text = text.replace(
            "plans_by = \"session\"\n",
            &format!("plans_by = \"owner\"\nstop_on_plan_change = false\n\n[areas.plans]\n{plans}"),
        );
    }
    let cfg = parse_build("m39", &text, Path::new("m39.toml")).unwrap();
    assert_eq!(cfg.areas.ids.len(), 3);
    cfg
}

fn entry(area: &str, path: &str, text: &[u8]) -> String {
    format!(
        "\"{area}\" = {{ path = \"{path}\", sha256 = \"{}\" }}\n",
        sha256_hex(text)
    )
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

fn failed(kind: GhErrorKind) -> GhError {
    GhError {
        status: Some(500),
        message: "scripted".to_string(),
        kind,
    }
}

fn issues_path() -> String {
    format!("{R}/issues?labels=m39-area&state=all&{PAGE}")
}

fn issue(area: &str, number: u64, labels: &[&str], login: &str) -> Value {
    let mut all = vec!["m39-area".to_string()];
    all.extend(labels.iter().map(|s| s.to_string()));
    json!({
        "number": number,
        "title": format!("M39 build, area {area}: something"),
        "labels": all.iter().map(|n| json!({"name": n})).collect::<Vec<_>>(),
        "state": "open",
        "user": {"login": login, "type": "User"}
    })
}

/// The area issues: `00` built (its merged PR found), `01` and `02` the owner's, unbuilt.
fn owners_issues(gh: &mut FakeGh) {
    gh.on(
        Method::Get,
        &issues_path(),
        Ok(json!([
            issue("00", 5, &["m39-built"], "owner"),
            issue("01", 6, &[], "owner"),
            issue("02", 7, &[], "owner"),
        ])),
    );
    merged(gh, "00");
}

fn merged(gh: &mut FakeGh, area: &str) {
    gh.on(
        Method::Get,
        &prs("closed", area),
        Ok(json!([{"number": 12, "merged_at": "2026-11-22T10:00:00Z"}])),
    );
}

/// A file on a branch: its path, its mode and its bytes.
type File<'a> = (&'a str, &'a str, &'a [u8]);

/// A case: its name, the base branch's files, the bytes the config approves, the words of the `✗`.
type Case<'a> = (&'a str, Vec<File<'a>>, &'a [u8], Vec<&'a str>);

/// The base branch at `BASE_AT`, its tree holding `files`, each blob readable.
fn base_with(gh: &mut FakeGh, files: &[File]) {
    gh.on(
        Method::Get,
        &format!("{R}/branches/main"),
        Ok(json!({"commit": {"sha": BASE_AT, "commit": {"tree": {"sha": "tree-base"}}}})),
    );
    let entries: Vec<Value> = files
        .iter()
        .map(|(p, mode, bytes)| {
            let kind = if *mode == "160000" { "commit" } else { "blob" };
            json!({"path": p, "mode": mode, "type": kind, "sha": git_blob_sha(bytes)})
        })
        .collect();
    gh.on(
        Method::Get,
        &format!("{R}/git/trees/tree-base?recursive=1"),
        Ok(json!({"truncated": false, "tree": entries})),
    );
    for (_, _, bytes) in files {
        let sha = git_blob_sha(bytes);
        gh.on(
            Method::Get,
            &format!("{R}/git/blobs/{sha}"),
            Ok(json!({"encoding": "base64", "content": base64(bytes), "sha": sha})),
        );
    }
}

/// The integration branch not there yet (so `base changes` passes after one read of each branch),
/// and no merged pull request for any area, unless the test scripted them: answers a test scripts
/// later would never be served.
fn defaults(gh: &mut FakeGh) {
    if !gh.has(Method::Get, &format!("{R}/branches/main")) {
        gh.on(
            Method::Get,
            &format!("{R}/branches/main"),
            Ok(json!({"commit": {"sha": BASE_AT, "commit": {"tree": {"sha": "tree-base"}}}})),
        );
    }
    if !gh.has(Method::Get, &format!("{R}/branches/m39-build")) {
        gh.on(
            Method::Get,
            &format!("{R}/branches/m39-build"),
            Err(GhError {
                status: Some(404),
                message: "Branch not found".to_string(),
                kind: GhErrorKind::Other,
            }),
        );
    }
    for area in ["00", "01", "02"] {
        for state in ["closed", "open"] {
            let path = prs(state, area);
            if !gh.has(Method::Get, &path) {
                gh.on(Method::Get, &path, Ok(json!([])));
            }
        }
    }
}

fn prs(state: &str, area: &str) -> String {
    format!("{R}/pulls?state={state}&base=m39-build&head=Consultologist%3Am39-area-{area}&{PAGE}")
}

/// The pass line of `base changes` with no integration branch yet.
const NO_INTEGRATION: &str = "✓ base changes: m39-build does not exist yet, so nothing on main \
                              (at b000000) is missing from it\n";

fn report(gh: &mut FakeGh, cfg: &BuildConfig) -> (String, bool) {
    defaults(gh);
    let mut buf = Vec::new();
    let failed = {
        let mut r = Report::new(&mut buf, Style::resolve(ColorChoice::Never, false, None));
        rows(gh, cfg, &mut r);
        r.failed()
    };
    (String::from_utf8(buf).unwrap(), failed)
}

/// The lines of `out` that start with `mark name`.
fn lines<'a>(out: &'a str, mark: &str, name: &str) -> Vec<&'a str> {
    let head = format!("{mark} {name}");
    out.lines()
        .filter(|l| *l == head || l.starts_with(&format!("{head}: ")))
        .collect()
}

#[track_caller]
fn has_line(out: &str, mark: &str, name: &str, words: &[&str]) {
    let found = lines(out, mark, name);
    assert!(
        found.iter().any(|l| words.iter().all(|w| l.contains(w))),
        "no \"{mark} {name}\" line with {words:?} in:\n{out}"
    );
}

#[track_caller]
fn only_gets(gh: &FakeGh) {
    for (m, p, f) in gh.calls() {
        assert_eq!(m, Method::Get, "{p}");
        assert!(f.is_empty(), "{p}");
    }
}

// ---- none of the settings ----

/// With every new setting at "session" and `stop_on_base_change = false`, the only new row is `base
/// changes` (R28): no `plans` or `area issues` row, and nothing read but the two branches. The rows
/// before these are written elsewhere, unchanged.
#[test]
fn only_base_changes_when_no_other_setting_asks() {
    let mut gh = FakeGh::new();
    let (out, failed) = report(&mut gh, &config("session", None, false));
    assert_eq!(out, NO_INTEGRATION);
    assert!(!failed);
    let paths: Vec<String> = gh.calls().into_iter().map(|c| c.1).collect();
    assert_eq!(
        paths,
        [
            format!("{R}/branches/main"),
            format!("{R}/branches/m39-build")
        ]
    );
}

// ---- plans ----

#[test]
fn plans_pass_when_every_unbuilt_area_has_its_plan_on_the_base_branch() {
    let plans = format!(
        "{}{}",
        entry("01", "docs/plans/01.md", TEXT.as_bytes()),
        entry("02", "docs/plans/02.md", b"# Area 02\n")
    );
    let mut gh = FakeGh::new();
    owners_issues(&mut gh);
    base_with(
        &mut gh,
        &[
            ("docs/plans/01.md", "100644", TEXT.as_bytes()),
            ("docs/plans/02.md", "100755", b"# Area 02\n"),
        ],
    );
    let (out, failed) = report(&mut gh, &config("session", Some(&plans), false));
    assert!(!failed, "{out}");
    // Area 00 is built: it needs no plan.
    assert_eq!(
        out,
        format!("✓ plans: each unbuilt area's plan is on main as approved\n{NO_INTEGRATION}")
    );
    only_gets(&gh);
}

/// An unbuilt area with no entry is work still to do: a `!` in the driver's words, and the step.
#[test]
fn plans_warn_of_an_unbuilt_area_without_an_entry() {
    let plans = entry("01", "docs/plans/01.md", TEXT.as_bytes());
    let mut gh = FakeGh::new();
    owners_issues(&mut gh);
    base_with(&mut gh, &[("docs/plans/01.md", "100644", TEXT.as_bytes())]);
    let (out, failed) = report(&mut gh, &config("session", Some(&plans), false));
    assert!(!failed, "{out}");
    has_line(
        &out,
        "!",
        "plans",
        &[
            "[areas.plans] has no plan for area 02, so none of its sessions starts",
            "merge its plan into main, then: `sudo factoryctl add plan m39 02 '<path>'`",
        ],
    );
    assert!(!out.contains("area 00"), "{out}");
    assert!(lines(&out, "✓", "plans").is_empty(), "{out}");
}

/// The plans the driver would stop for are each a `✗`: missing from the base branch, another hash,
/// a link, not UTF-8, too long for a session request.
#[test]
fn plans_fail_for_each_plan_the_driver_would_stop_for() {
    let long = vec![b'a'; MAX_BODY + 1];
    let too_long = format!(
        "area 01's plan docs/plans/01.md on main is {} bytes, over the {MAX_BODY} a session \
         request takes; nothing is cut",
        MAX_BODY + 1
    );
    let latin1: &[u8] = b"caf\xe9\n";
    let cases: Vec<Case> = vec![
        (
            "missing",
            vec![],
            TEXT.as_bytes(),
            vec![
                "area 01's plan docs/plans/01.md on main is not there; the config approves \
                 SHA-256",
            ],
        ),
        (
            "another hash",
            vec![("docs/plans/01.md", "100644", b"# Changed\n")],
            TEXT.as_bytes(),
            vec![
                "area 01's plan docs/plans/01.md on main has SHA-256",
                "To approve it as it is on main: `sudo factoryctl add plan m39 01 \
                 docs/plans/01.md`",
            ],
        ),
        (
            "a link",
            vec![("docs/plans/01.md", "120000", b"elsewhere.md")],
            TEXT.as_bytes(),
            vec![
                "area 01's plan docs/plans/01.md on main is a symbolic link; the config approves \
                 SHA-256",
                "Put the plan there on main first, as a plain file with no link on the way to it",
            ],
        ),
        (
            "behind a link",
            vec![("docs/plans", "120000", b"elsewhere")],
            TEXT.as_bytes(),
            vec![
                "area 01's plan docs/plans/01.md on main is behind a symbolic link (docs/plans); \
                 the config approves SHA-256",
            ],
        ),
        (
            "a folder",
            vec![("docs/plans/01.md/a.md", "100644", TEXT.as_bytes())],
            TEXT.as_bytes(),
            vec![
                "area 01's plan docs/plans/01.md on main is not a plain file; the config approves \
                 SHA-256",
            ],
        ),
        (
            "a submodule",
            vec![("docs/plans/01.md", "160000", b"module")],
            TEXT.as_bytes(),
            vec![
                "area 01's plan docs/plans/01.md on main is not a plain file; the config approves \
                 SHA-256",
            ],
        ),
        (
            "not UTF-8",
            vec![("docs/plans/01.md", "100644", latin1)],
            latin1,
            vec!["as the config approves) is not UTF-8"],
        ),
        (
            "too long",
            vec![("docs/plans/01.md", "100644", &long)],
            &long,
            vec![&too_long],
        ),
    ];
    for (case, files, approved, words) in cases {
        let plans = format!(
            "{}{}",
            entry("01", "docs/plans/01.md", approved),
            entry("02", "docs/02.md", b"# Area 02\n")
        );
        let mut files = files;
        files.push(("docs/02.md", "100644", b"# Area 02\n"));
        let mut gh = FakeGh::new();
        owners_issues(&mut gh);
        base_with(&mut gh, &files);
        let (out, failed) = report(&mut gh, &config("session", Some(&plans), false));
        assert!(failed, "{case}: {out}");
        has_line(&out, "✗", "plans", &words);
        assert_eq!(lines(&out, "✗", "plans").len(), 1, "{case}: {out}");
        assert!(lines(&out, "✓", "plans").is_empty(), "{case}: {out}");
    }
}

/// A plan that is not over the file limit but does not fit in a request with the JSON around it.
#[test]
fn plans_fail_for_a_plan_whose_request_is_too_long() {
    // Every quote is written `\"` in JSON: half the limit in quotes doubles past it.
    let text = "\"".repeat(MAX_BODY / 2 + 10);
    let plans = format!(
        "{}{}",
        entry("01", "docs/plans/01.md", text.as_bytes()),
        entry("02", "docs/plans/02.md", b"# Area 02\n")
    );
    let mut gh = FakeGh::new();
    owners_issues(&mut gh);
    base_with(
        &mut gh,
        &[
            ("docs/plans/01.md", "100644", text.as_bytes()),
            ("docs/plans/02.md", "100644", b"# Area 02\n"),
        ],
    );
    let (out, failed) = report(&mut gh, &config("session", Some(&plans), false));
    assert!(failed, "{out}");
    has_line(
        &out,
        "✗",
        "plans",
        &[
            "area 01's plan docs/plans/01.md on main cannot be sent to a session: the approved \
             plan takes",
            "bytes a session request takes",
        ],
    );
}

/// An entry that names a commit is checked there too, as `run`'s start checks it.
#[test]
fn plans_fail_for_a_pinned_commit_that_holds_another_file() {
    let plans = format!(
        "\"01\" = {{ path = \"docs/plans/01.md\", sha256 = \"{}\", commit = \"{PIN}\" }}\n{}",
        sha256_hex(TEXT.as_bytes()),
        entry("02", "docs/plans/02.md", b"# Area 02\n")
    );
    let mut gh = FakeGh::new();
    owners_issues(&mut gh);
    base_with(
        &mut gh,
        &[
            ("docs/plans/01.md", "100644", TEXT.as_bytes()),
            ("docs/plans/02.md", "100644", b"# Area 02\n"),
        ],
    );
    gh.on(
        Method::Get,
        &format!("{R}/git/commits/{PIN}"),
        Ok(json!({"tree": {"sha": "tree-pin"}})),
    );
    let old = b"# Old\n";
    gh.on(
        Method::Get,
        &format!("{R}/git/trees/tree-pin?recursive=1"),
        Ok(json!({"truncated": false, "tree": [
            {"path": "docs/plans/01.md", "mode": "100644", "type": "blob", "sha": git_blob_sha(old)}
        ]})),
    );
    gh.on(
        Method::Get,
        &format!("{R}/git/blobs/{}", git_blob_sha(old)),
        Ok(json!({"encoding": "base64", "content": base64(old)})),
    );
    let (out, failed) = report(&mut gh, &config("session", Some(&plans), false));
    assert!(failed, "{out}");
    has_line(
        &out,
        "✗",
        "plans",
        &[&format!(
            "The approved plan of area 01, docs/plans/01.md at commit {PIN}, has SHA-256 {}",
            sha256_hex(old)
        )],
    );
}

/// What cannot be read is said, never passed: the area issues, the base branch's tree, a blob.
#[test]
fn plans_that_cannot_be_read_fail() {
    let plans = entry("01", "docs/plans/01.md", TEXT.as_bytes());
    let cfg = config("session", Some(&plans), false);

    let mut gh = FakeGh::new();
    gh.on(Method::Get, &issues_path(), Err(failed(GhErrorKind::Other)));
    let (out, failed_) = report(&mut gh, &cfg);
    assert!(failed_, "{out}");
    has_line(
        &out,
        "✗",
        "plans",
        &["which areas are built could not be read"],
    );
    assert!(lines(&out, "✓", "plans").is_empty(), "{out}");

    let mut gh = FakeGh::new();
    owners_issues(&mut gh);
    gh.on(
        Method::Get,
        &format!("{R}/branches/main"),
        Err(failed(GhErrorKind::Unreachable)),
    );
    let (out, failed_) = report(&mut gh, &cfg);
    assert!(failed_, "{out}");
    has_line(
        &out,
        "✗",
        "plans",
        &[
            "the plans on main could not be read",
            "cannot read branch main",
        ],
    );

    let mut gh = FakeGh::new();
    owners_issues(&mut gh);
    gh.on(
        Method::Get,
        &format!("{R}/branches/main"),
        Ok(json!({"commit": {"sha": BASE_AT, "commit": {"tree": {"sha": "tree-base"}}}})),
    );
    gh.on(
        Method::Get,
        &format!("{R}/git/trees/tree-base?recursive=1"),
        Ok(json!({"truncated": true, "tree": []})),
    );
    let (out, failed_) = report(&mut gh, &cfg);
    assert!(failed_, "{out}");
    has_line(&out, "✗", "plans", &["truncated"]);

    let mut gh = FakeGh::new();
    owners_issues(&mut gh);
    let sha = git_blob_sha(TEXT.as_bytes());
    gh.on(
        Method::Get,
        &format!("{R}/git/blobs/{sha}"),
        Err(failed(GhErrorKind::Other)),
    );
    base_with(&mut gh, &[("docs/plans/01.md", "100644", TEXT.as_bytes())]);
    let (out, failed_) = report(&mut gh, &cfg);
    assert!(failed_, "{out}");
    has_line(
        &out,
        "✗",
        "plans",
        &["cannot read docs/plans/01.md on main"],
    );
}

// ---- area issues ----

#[test]
fn area_issues_pass_when_the_owner_created_each_unbuilt_areas_issue() {
    let mut gh = FakeGh::new();
    gh.on(
        Method::Get,
        &issues_path(),
        Ok(json!([
            // Built: who created it never matters.
            issue("00", 5, &["m39-built"], "session-bot"),
            issue("01", 6, &[], "owner"),
            issue("02", 7, &[], "Owner"),
        ])),
    );
    merged(&mut gh, "00");
    let (out, failed) = report(&mut gh, &config("owner", None, false));
    assert!(!failed, "{out}");
    assert_eq!(
        out,
        format!("✓ area issues: each unbuilt area has an issue owner created\n{NO_INTEGRATION}")
    );
    only_gets(&gh);
}

/// An unbuilt area with no issue, or with an issue someone else created, is a `!` naming it, in the
/// driver's words; GitHub's login is escaped.
#[test]
fn area_issues_warn_of_each_unbuilt_area_without_the_owners_issue() {
    let mut gh = FakeGh::new();
    gh.on(
        Method::Get,
        &issues_path(),
        Ok(json!([
            issue("00", 5, &[], "owner"),
            issue("01", 6, &[], "bot\u{1b}[31m"),
        ])),
    );
    let (out, failed) = report(&mut gh, &config("owner", None, false));
    assert!(!failed, "{out}");
    has_line(
        &out,
        "!",
        "area issues",
        &[
            "area 01's issue #6 was created by bot\\x5cx1b[31m, and areas.issues_by is \"owner\"",
            "then owner creates the area's issue, titled \"M39 build, area 01: <subject>\", with \
             the label m39-area",
        ],
    );
    has_line(
        &out,
        "!",
        "area issues",
        &[
            "area 02 has no issue, and areas.issues_by is \"owner\": owner creates it, titled \
           \"M39 build, area 02: <subject>\"",
        ],
    );
    assert_eq!(lines(&out, "!", "area issues").len(), 2, "{out}");
    assert!(!out.contains('\u{1b}'), "{out}");
}

/// Two issues for one area stop the run whoever created them: a `✗`, naming each author.
#[test]
fn area_issues_fail_for_an_area_two_issues_match() {
    let mut gh = FakeGh::new();
    gh.on(
        Method::Get,
        &issues_path(),
        Ok(json!([
            issue("00", 5, &[], "owner"),
            issue("01", 6, &[], "owner"),
            issue("01", 8, &[], "session-bot"),
            issue("02", 7, &[], "owner"),
        ])),
    );
    let (out, failed) = report(&mut gh, &config("owner", None, false));
    assert!(failed, "{out}");
    has_line(
        &out,
        "✗",
        "area issues",
        &["issues #6 (created by owner), #8 (created by session-bot) all match area 01"],
    );
}

#[test]
fn area_issues_that_cannot_be_read_fail() {
    let mut gh = FakeGh::new();
    gh.on(
        Method::Get,
        &issues_path(),
        Err(failed(GhErrorKind::Unreachable)),
    );
    let (out, failed_) = report(&mut gh, &config("owner", None, false));
    assert!(failed_, "{out}");
    has_line(
        &out,
        "✗",
        "area issues",
        &["which areas are built could not be read"],
    );
    assert!(lines(&out, "✓", "area issues").is_empty(), "{out}");

    // Whether a labelled area is built cannot be read: that area is said, the others checked.
    let mut gh = FakeGh::new();
    gh.on(
        Method::Get,
        &issues_path(),
        Ok(json!([
            issue("00", 5, &["m39-built"], "owner"),
            issue("01", 6, &[], "owner"),
            issue("02", 7, &[], "owner"),
        ])),
    );
    gh.on(
        Method::Get,
        &prs("closed", "00"),
        Err(failed(GhErrorKind::Other)),
    );
    let (out, failed_) = report(&mut gh, &config("owner", None, false));
    assert!(failed_, "{out}");
    has_line(
        &out,
        "✗",
        "area issues",
        &["whether area 00 is built could not be read"],
    );
}

/// The two rows share one read of the issues.
#[test]
fn plans_and_area_issues_read_the_issues_once() {
    let plans = format!(
        "{}{}",
        entry("01", "docs/plans/01.md", TEXT.as_bytes()),
        entry("02", "docs/plans/02.md", b"# Area 02\n")
    );
    let mut gh = FakeGh::new();
    owners_issues(&mut gh);
    base_with(
        &mut gh,
        &[
            ("docs/plans/01.md", "100644", TEXT.as_bytes()),
            ("docs/plans/02.md", "100644", b"# Area 02\n"),
        ],
    );
    let (out, failed) = report(&mut gh, &config("owner", Some(&plans), false));
    assert!(!failed, "{out}");
    assert_eq!(
        out,
        format!(
            "✓ plans: each unbuilt area's plan is on main as approved\n\
             ✓ area issues: each unbuilt area has an issue owner created\n{NO_INTEGRATION}"
        )
    );
    let reads = gh
        .calls()
        .iter()
        .filter(|(_, p, _)| *p == issues_path())
        .count();
    assert_eq!(reads, 1);
}

// ---- base changes ----

/// The base and the integration branch at their commits, where they meet, and the files of the three
/// trees, each `(path, sha)`.
fn branches_at(
    gh: &mut FakeGh,
    met: &[(&str, &str)],
    base: &[(&str, &str)],
    build: &[(&str, &str)],
) {
    for (branch, at) in [("main", BASE_AT), ("m39-build", BUILD_AT)] {
        gh.on(
            Method::Get,
            &format!("{R}/branches/{branch}"),
            Ok(json!({"commit": {"sha": at}})),
        );
    }
    gh.on(
        Method::Get,
        &format!("{R}/compare/{BASE_AT}...{BUILD_AT}?per_page=1"),
        Ok(json!({"merge_base_commit": {"sha": MET_AT}})),
    );
    for (at, files) in [(MET_AT, met), (BASE_AT, base), (BUILD_AT, build)] {
        let entries: Vec<Value> = files
            .iter()
            .map(|(p, sha)| json!({"path": p, "mode": "100644", "type": "blob", "sha": sha}))
            .collect();
        gh.on(
            Method::Get,
            &format!("{R}/git/commits/{at}"),
            Ok(json!({"tree": {"sha": format!("tree-{at}")}})),
        );
        gh.on(
            Method::Get,
            &format!("{R}/git/trees/tree-{at}?recursive=1"),
            Ok(json!({"truncated": false, "tree": entries})),
        );
    }
}

#[test]
fn base_changes_pass_when_no_protected_file_changed_on_the_base_branch() {
    let mut gh = FakeGh::new();
    branches_at(
        &mut gh,
        &[("CLAUDE.md", "old")],
        &[("CLAUDE.md", "old"), ("src/a.rs", "new")],
        &[("CLAUDE.md", "old")],
    );
    for stop in [false, true] {
        let mut gh = FakeGh::new();
        branches_at(
            &mut gh,
            &[("CLAUDE.md", "old")],
            &[("CLAUDE.md", "old"), ("src/a.rs", "new")],
            &[("CLAUDE.md", "old")],
        );
        let (out, failed) = report(&mut gh, &config("session", None, stop));
        assert!(!failed, "{out}");
        assert_eq!(
            out,
            "✓ base changes: no protected file changed on main (at b000000) that m39-build (at \
             c000000) lacks\n"
        );
        only_gets(&gh);
    }
    // No integration branch yet: run makes it from the base branch.
    let mut gh = FakeGh::new();
    let (out, _) = report(&mut gh, &config("session", None, true));
    assert_eq!(out, NO_INTEGRATION);
}

/// Changed protected files are named (escaped, at most 20) with the driver's words and what to do: a
/// `!` with `stop_on_base_change = false`, which only logs them, and a `✗` with `true`, which stops
/// (R28).
#[test]
fn base_changes_warn_naming_the_files_or_fail_when_they_stop() {
    for stop in [false, true] {
        base_changes_named(stop);
    }
}

fn base_changes_named(stop: bool) {
    let mut gh = FakeGh::new();
    let mut base: Vec<(String, &str)> = (0..22)
        .map(|n| (format!(".github/w{n:02}.yml"), "new"))
        .collect();
    base.push((".github/\u{1b}.yml".to_string(), "new"));
    let base: Vec<(&str, &str)> = base.iter().map(|(p, s)| (p.as_str(), *s)).collect();
    branches_at(&mut gh, &[], &base, &[]);
    let (out, failed) = report(&mut gh, &config("session", None, stop));
    let (mark, other, then) = if stop {
        (
            "✗",
            "!",
            "the run stops before the next area's first session",
        )
    } else {
        (
            "!",
            "✗",
            "the run goes on and logs them (stop_on_base_change = false)",
        )
    };
    assert_eq!(failed, stop, "{out}");
    has_line(
        &out,
        mark,
        "base changes",
        &[
            "protected files changed on main, and m39-build does not have the changes: \
             .github/\\x5cx1b.yml, .github/w00.yml, ",
            "and 3 more",
            then,
            "Bring the base branch into the integration branch",
        ],
    );
    assert!(!out.contains(".github/w19.yml"), "{out}");
    assert!(lines(&out, other, "base changes").is_empty(), "{out}");
    assert!(!out.contains('\u{1b}'), "{out}");
}

#[test]
fn base_changes_that_cannot_be_read_fail() {
    let mut gh = FakeGh::new();
    gh.on(
        Method::Get,
        &format!("{R}/branches/main"),
        Err(failed(GhErrorKind::Unreachable)),
    );
    for stop in [false, true] {
        let (out, failed_) = report(&mut gh, &config("session", None, stop));
        assert!(failed_, "{out}");
        has_line(
            &out,
            "✗",
            "base changes",
            &[
                "whether protected files changed on main could not be read",
                "cannot read branch main",
            ],
        );
    }

    let mut fresh = FakeGh::new();
    // The truncated tree first: FakeGh serves a path's answers in the order scripted.
    fresh.on(
        Method::Get,
        &format!("{R}/git/trees/tree-{MET_AT}?recursive=1"),
        Ok(json!({"truncated": true, "tree": []})),
    );
    branches_at(&mut fresh, &[], &[("CLAUDE.md", "new")], &[]);
    let (out, failed_) = report(&mut fresh, &config("session", None, true));
    assert!(failed_, "{out}");
    has_line(&out, "✗", "base changes", &["truncated"]);
}

// ---- an area the driver marks built ----

/// The issue of area 01 has no built label, but its pull request is merged and none is open: the
/// driver marks it built (whoever filed the issue, R27), so neither row asks anything of it.
fn repaired(gh: &mut FakeGh, filed_by: &str, labels: &[&str]) {
    gh.on(
        Method::Get,
        &issues_path(),
        Ok(json!([
            issue("00", 5, &[], "owner"),
            issue("01", 6, labels, filed_by),
            issue("02", 7, &[], "owner"),
        ])),
    );
    merged(gh, "01");
}

#[test]
fn an_area_the_driver_marks_built_needs_no_plan() {
    let plans = format!(
        "{}{}",
        entry("00", "docs/plans/00.md", TEXT.as_bytes()),
        entry("02", "docs/plans/02.md", TEXT.as_bytes())
    );
    let mut gh = FakeGh::new();
    repaired(&mut gh, "owner", &[]);
    base_with(
        &mut gh,
        &[
            ("docs/plans/00.md", "100644", TEXT.as_bytes()),
            ("docs/plans/02.md", "100644", TEXT.as_bytes()),
        ],
    );
    let (out, failed) = report(&mut gh, &config("session", Some(&plans), false));
    assert!(!failed, "{out}");
    assert!(!out.contains("area 01"), "{out}");
    assert_eq!(lines(&out, "✓", "plans").len(), 1, "{out}");

    // An open pull request, or the needs-decision label, and the driver does not mark it.
    for (open, labels) in [(true, &[][..]), (false, &["needs-decision"][..])] {
        let mut gh = FakeGh::new();
        repaired(&mut gh, "owner", labels);
        if open {
            gh.on(Method::Get, &prs("open", "01"), Ok(json!([{"number": 14}])));
        }
        base_with(
            &mut gh,
            &[
                ("docs/plans/00.md", "100644", TEXT.as_bytes()),
                ("docs/plans/02.md", "100644", TEXT.as_bytes()),
            ],
        );
        let (out, _) = report(&mut gh, &config("session", Some(&plans), false));
        has_line(
            &out,
            "!",
            "plans",
            &["[areas.plans] has no plan for area 01"],
        );
    }
}

#[test]
fn an_area_the_driver_marks_built_needs_no_issue_of_the_owners() {
    let mut gh = FakeGh::new();
    repaired(&mut gh, "session-bot", &[]);
    let (out, failed_) = report(&mut gh, &config("owner", None, false));
    assert!(!failed_, "{out}");
    assert_eq!(
        out,
        format!("✓ area issues: each unbuilt area has an issue owner created\n{NO_INTEGRATION}")
    );

    let mut gh = FakeGh::new();
    repaired(&mut gh, "session-bot", &[]);
    gh.on(Method::Get, &prs("open", "01"), Ok(json!([{"number": 14}])));
    let (out, _) = report(&mut gh, &config("owner", None, false));
    has_line(
        &out,
        "!",
        "area issues",
        &["area 01's issue #6 was created by session-bot"],
    );

    // Whether it is merged cannot be read: said, never passed.
    let mut gh = FakeGh::new();
    gh.on(
        Method::Get,
        &issues_path(),
        Ok(json!([
            issue("00", 5, &[], "owner"),
            issue("01", 6, &[], "session-bot")
        ])),
    );
    gh.on(
        Method::Get,
        &prs("closed", "01"),
        Err(failed(GhErrorKind::Other)),
    );
    let (out, failed_) = report(&mut gh, &config("owner", None, false));
    assert!(failed_, "{out}");
    has_line(
        &out,
        "✗",
        "area issues",
        &["whether area 01 is built could not be read"],
    );
    // The open PR is read first, as the driver reads it.
    let calls: Vec<String> = gh.calls().into_iter().map(|c| c.1).collect();
    let at = |path: String| calls.iter().position(|p| *p == path).unwrap();
    assert!(at(prs("open", "01")) < at(prs("closed", "01")), "{calls:?}");
}

#[test]
fn open_pr_and_merged_read_failing_is_not_a_failure() {
    let mut gh = FakeGh::new();
    gh.on(
        Method::Get,
        &issues_path(),
        Ok(json!([
            issue("00", 5, &[], "owner"),
            issue("01", 6, &[], "owner")
        ])),
    );
    gh.on(Method::Get, &prs("open", "01"), Ok(json!([{"number": 14}])));
    gh.on(
        Method::Get,
        &prs("closed", "01"),
        Err(GhError {
            status: Some(502),
            message: "Bad Gateway".to_string(),
            kind: GhErrorKind::Other,
        }),
    );
    let (out, failed_) = report(&mut gh, &config("owner", None, false));
    assert!(!failed_, "{out}");
    assert!(!out.contains("area 01"), "{out}");
}

//! The config editor changes the text of a list or of a plan's entry and nothing else.

use factoryctl::config::ApprovedPlan;
use factoryctl::config_edit::{Edit, append_area, append_protected, check_edit, set_plan};

const SHA_A: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
const SHA_B: &str = "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";
const COMMIT: &str = "cccccccccccccccccccccccccccccccccccccccc";

fn plan(path: &str, sha: &str, commit: Option<&str>) -> ApprovedPlan {
    ApprovedPlan {
        path: path.to_string(),
        sha256: sha.to_string(),
        commit: commit.map(str::to_string),
    }
}

/// A file around the edited places: the comments, blank lines and order are what must stay.
fn file(ids: &str, plans: &str, protected: &str) -> String {
    format!(
        "# the build\nformat = 3\n\n[build]\nname = \"fctest\" # the name\n\n[areas]\n# the areas\n{ids}\nplans_by = \"owner\"\n\n{plans}\n[protected]\n# extra\n{protected}\n\n[gate]\nowner = \"someone\"\n"
    )
}

fn plans_header(entries: &str) -> String {
    format!("[areas.plans] # approved\n{entries}")
}

#[test]
fn append_area_on_a_one_line_list() {
    let before = file(r#"ids = ["00", "01"]"#, "", "extra = []");
    let after = file(r#"ids = ["00", "01", "02"]"#, "", "extra = []");
    assert_eq!(append_area(&before, "02").unwrap(), after);
}

#[test]
fn append_area_on_an_empty_list() {
    let before = file("ids = []", "", "extra = []");
    let after = file(r#"ids = ["00"]"#, "", "extra = []");
    assert_eq!(append_area(&before, "00").unwrap(), after);
}

#[test]
fn append_area_on_a_list_over_several_lines() {
    let with = file("ids = [\n    \"00\",\n    \"01\",\n]", "", "extra = []");
    let with_after = file(
        "ids = [\n    \"00\",\n    \"01\",\n    \"02\",\n]",
        "",
        "extra = []",
    );
    assert_eq!(append_area(&with, "02").unwrap(), with_after);

    let without = file("ids = [\n  \"00\",\n  \"01\"\n]", "", "extra = []");
    let without_after = file(
        "ids = [\n  \"00\",\n  \"01\",\n  \"02\"\n]",
        "",
        "extra = []",
    );
    assert_eq!(append_area(&without, "02").unwrap(), without_after);
}

#[test]
fn append_area_leaves_a_comment_after_the_last_id_where_it_is() {
    let before = file(
        "ids = [\n  \"00\",\n  \"01\", # the last\n]",
        "",
        "extra = []",
    );
    let after = file(
        "ids = [\n  \"00\",\n  \"01\", # the last\n  \"02\",\n]",
        "",
        "extra = []",
    );
    assert_eq!(append_area(&before, "02").unwrap(), after);

    let before = file(
        "ids = [\n  \"00\",\n  \"01\" # the last\n]",
        "",
        "extra = []",
    );
    let after = file(
        "ids = [\n  \"00\",\n  \"01\", # the last\n  \"02\"\n]",
        "",
        "extra = []",
    );
    assert_eq!(append_area(&before, "02").unwrap(), after);
}

#[test]
fn append_area_refuses_what_makes_the_edit_wrong() {
    let text = file(r#"ids = ["00", "01"]"#, "", "extra = []");
    let e = append_area(&text, "01").unwrap_err();
    assert!(
        e.contains("areas.ids") && e.contains("\"01\"") && e.contains("already"),
        "{e}"
    );
    let e = append_area(&text, "a b").unwrap_err();
    assert!(e.contains("areas.ids") && e.contains("not allowed"), "{e}");
    let e = append_area(&text, "").unwrap_err();
    assert!(e.contains("areas.ids") && e.contains("not allowed"), "{e}");
    let e = append_area("[areas]\nplans_by = \"owner\"\n", "00").unwrap_err();
    assert!(e.contains("areas.ids"), "{e}");
    let e = append_area("[build]\nname = \"x\"\n", "00").unwrap_err();
    assert!(e.contains("areas.ids"), "{e}");
    let e = append_area("[areas]\nids = \"00\"\n", "00").unwrap_err();
    assert!(e.contains("areas.ids") && e.contains("list"), "{e}");
    let e = append_area("[areas\nids = [", "00").unwrap_err();
    assert!(e.contains("not TOML"), "{e}");
}

#[test]
fn append_protected_on_empty_and_on_a_list() {
    let before = file(r#"ids = ["00"]"#, "", "extra = []");
    let after = file(r#"ids = ["00"]"#, "", r#"extra = ["docs/x.md"]"#);
    assert_eq!(append_protected(&before, "docs/x.md").unwrap(), after);

    let before = file(r#"ids = ["00"]"#, "", r#"extra = ["a/", "b.md"]"#);
    let after = file(
        r#"ids = ["00"]"#,
        "",
        r#"extra = ["a/", "b.md", "docs/x.md"]"#,
    );
    assert_eq!(append_protected(&before, "docs/x.md").unwrap(), after);

    let before = file(
        r#"ids = ["00"]"#,
        "",
        "extra = [\n  \"a/\",\n  \"b.md\",\n]",
    );
    let after = file(
        r#"ids = ["00"]"#,
        "",
        "extra = [\n  \"a/\",\n  \"b.md\",\n  \"docs/x.md\",\n]",
    );
    assert_eq!(append_protected(&before, "docs/x.md").unwrap(), after);
}

#[test]
fn append_protected_quotes_what_needs_it_and_refuses_a_repeat() {
    let before = file(r#"ids = ["00"]"#, "", "extra = []");
    let out = append_protected(&before, "a\"b\\c").unwrap();
    assert!(out.contains(r#"extra = ["a\"b\\c"]"#), "{out}");
    let e = append_protected(&out, "a\"b\\c").unwrap_err();
    assert!(
        e.contains("protected.extra") && e.contains("already"),
        "{e}"
    );
    let e = append_protected("[areas]\nids = []\n", "x").unwrap_err();
    assert!(e.contains("protected.extra"), "{e}");
}

#[test]
fn set_plan_adds_to_an_empty_table() {
    let before = file(r#"ids = ["00"]"#, &plans_header(""), "extra = []");
    let after = file(
        r#"ids = ["00"]"#,
        &plans_header(&format!(
            "\"00\" = {{ path = \"docs/p0.md\", sha256 = \"{SHA_A}\", commit = \"{COMMIT}\" }}\n"
        )),
        "extra = []",
    );
    let (got, old) = set_plan(&before, "00", &plan("docs/p0.md", SHA_A, Some(COMMIT))).unwrap();
    assert_eq!(got, after);
    assert_eq!(old, None);
}

#[test]
fn set_plan_adds_after_others_and_omits_a_missing_commit() {
    let one = format!("\"00\" = {{ path = \"docs/p0.md\", sha256 = \"{SHA_A}\" }} # first\n");
    let before = file(r#"ids = ["00", "01"]"#, &plans_header(&one), "extra = []");
    let two = format!("{one}\"01\" = {{ path = \"docs/p1.md\", sha256 = \"{SHA_B}\" }}\n");
    let after = file(r#"ids = ["00", "01"]"#, &plans_header(&two), "extra = []");
    let (got, old) = set_plan(&before, "01", &plan("docs/p1.md", SHA_B, None)).unwrap();
    assert_eq!(got, after);
    assert_eq!(old, None);
}

#[test]
fn set_plan_replaces_and_returns_the_old_entry() {
    let old_entry = format!(
        "\"00\" = {{ path = \"docs/p0.md\", sha256 = \"{SHA_A}\", commit = \"{COMMIT}\" }} # old\n"
    );
    let other = format!("\"01\" = {{ path = \"docs/p1.md\", sha256 = \"{SHA_A}\" }}\n");
    let before = file(
        r#"ids = ["00", "01"]"#,
        &plans_header(&format!("{old_entry}\n# keep\n{other}")),
        "extra = []",
    );
    let new_entry = format!("\"00\" = {{ path = \"docs/new.md\", sha256 = \"{SHA_B}\" }} # old\n");
    let after = file(
        r#"ids = ["00", "01"]"#,
        &plans_header(&format!("{new_entry}\n# keep\n{other}")),
        "extra = []",
    );
    let (got, old) = set_plan(&before, "00", &plan("docs/new.md", SHA_B, None)).unwrap();
    assert_eq!(got, after);
    assert_eq!(old, Some(plan("docs/p0.md", SHA_A, Some(COMMIT))));
}

#[test]
fn set_plan_works_on_an_inline_table() {
    let before = file(r#"ids = ["00", "01"]"#, "", "extra = []").replace(
        "plans_by = \"owner\"\n",
        "plans_by = \"owner\"\nplans = {}\n",
    );
    let entry0 = format!("{{ path = \"docs/p0.md\", sha256 = \"{SHA_A}\" }}");
    let (one, old) = set_plan(&before, "00", &plan("docs/p0.md", SHA_A, None)).unwrap();
    assert_eq!(old, None);
    assert!(
        one.contains(&format!("plans = {{ \"00\" = {entry0} }}\n")),
        "{one}"
    );
    assert_eq!(
        one.matches("plans").count(),
        before.matches("plans").count()
    );
    let (two, _) = set_plan(&one, "01", &plan("docs/p1.md", SHA_B, None)).unwrap();
    let entry1 = format!("{{ path = \"docs/p1.md\", sha256 = \"{SHA_B}\" }}");
    assert!(
        two.contains(&format!(
            "plans = {{ \"00\" = {entry0}, \"01\" = {entry1} }}\n"
        )),
        "{two}"
    );
    let (three, old) = set_plan(&two, "00", &plan("docs/q.md", SHA_B, Some(COMMIT))).unwrap();
    assert_eq!(old, Some(plan("docs/p0.md", SHA_A, None)));
    assert!(three.contains(&format!(
        "plans = {{ \"00\" = {{ path = \"docs/q.md\", sha256 = \"{SHA_B}\", commit = \"{COMMIT}\" }}, \"01\" = {entry1} }}\n"
    )), "{three}");
}

#[test]
fn set_plan_never_makes_a_second_table_and_names_the_forms_it_cannot_edit() {
    let p = plan("docs/p0.md", SHA_A, None);
    let dotted = file(r#"ids = ["00"]"#, "", "extra = []").replace(
        "plans_by = \"owner\"\n",
        "plans_by = \"owner\"\nplans.\"01\" = { path = \"x\", sha256 = \"y\" }\n",
    );
    let e = set_plan(&dotted, "00", &p).unwrap_err();
    assert!(e.contains("areas.plans") && e.contains("dotted"), "{e}");

    let subtables = file(
        r#"ids = ["00"]"#,
        &format!("[areas.plans.\"00\"]\npath = \"a\"\nsha256 = \"{SHA_A}\"\n"),
        "extra = []",
    );
    let e = set_plan(&subtables, "00", &p).unwrap_err();
    assert!(e.contains("areas.plans"), "{e}");

    let own = file(
        r#"ids = ["00"]"#,
        &format!("[areas.plans]\n[areas.plans.\"00\"]\npath = \"a\"\nsha256 = \"{SHA_A}\"\n"),
        "extra = []",
    );
    let e = set_plan(&own, "00", &p).unwrap_err();
    assert!(
        e.contains("areas.plans.\"00\"") && e.contains("table of its own"),
        "{e}"
    );

    let none = file(r#"ids = ["00"]"#, "", "extra = []");
    let e = set_plan(&none, "00", &p).unwrap_err();
    assert!(e.contains("areas.plans"), "{e}");
    let e = set_plan(&none, "a b", &p).unwrap_err();
    assert!(e.contains("areas.ids") && e.contains("not allowed"), "{e}");
    let e = set_plan("not [toml", "00", &p).unwrap_err();
    assert!(e.contains("TOML"), "{e}");
}

#[test]
fn set_plan_adds_after_entries_written_as_dotted_keys_or_tables() {
    // An entry a table of its own is left alone when another area is added.
    let own = file(
        r#"ids = ["00", "01"]"#,
        &format!("[areas.plans]\n[areas.plans.\"00\"]\npath = \"a\"\nsha256 = \"{SHA_A}\"\n"),
        "extra = []",
    );
    let (got, _) = set_plan(&own, "01", &plan("docs/p1.md", SHA_B, None)).unwrap();
    let want = own.replace(
        "[areas.plans]\n",
        &format!("[areas.plans]\n\"01\" = {{ path = \"docs/p1.md\", sha256 = \"{SHA_B}\" }}\n"),
    );
    assert_eq!(got, want);
}

#[test]
fn crlf_line_ends_and_a_missing_final_newline_stay() {
    let lf = file(
        "ids = [\n  \"00\",\n  \"01\",\n]",
        &plans_header(&format!(
            "\"00\" = {{ path = \"p\", sha256 = \"{SHA_A}\" }}\n"
        )),
        "extra = []",
    );
    let crlf = lf.replace('\n', "\r\n");
    let out = append_area(&crlf, "02").unwrap();
    assert_eq!(out, lf_to_crlf(&append_area(&lf, "02").unwrap()));
    let (out, _) = set_plan(&crlf, "01", &plan("q", SHA_B, None)).unwrap();
    let (want, _) = set_plan(&lf, "01", &plan("q", SHA_B, None)).unwrap();
    assert_eq!(out, lf_to_crlf(&want));
    let (out, _) = set_plan(&crlf, "00", &plan("q", SHA_B, None)).unwrap();
    let (want, _) = set_plan(&lf, "00", &plan("q", SHA_B, None)).unwrap();
    assert_eq!(out, lf_to_crlf(&want));
    let out = append_protected(&crlf, "x").unwrap();
    assert_eq!(out, lf_to_crlf(&append_protected(&lf, "x").unwrap()));
    assert!(!out.replace("\r\n", "").contains('\n'));

    // The last line has no newline: none is added.
    let bare = "[areas]\nids = [\"00\"]\nplans_by = \"owner\"\n[areas.plans]";
    let (out, _) = set_plan(bare, "00", &plan("p", SHA_A, None)).unwrap();
    assert_eq!(
        out,
        format!("{bare}\n\"00\" = {{ path = \"p\", sha256 = \"{SHA_A}\" }}")
    );
    let bare = "[protected]\nextra = [\n  \"a\",\n  \"b\"\n]";
    assert_eq!(
        append_protected(bare, "c").unwrap(),
        "[protected]\nextra = [\n  \"a\",\n  \"b\",\n  \"c\"\n]"
    );
    let bare = "[areas]\nids = [\"00\"]";
    assert_eq!(
        append_area(bare, "01").unwrap(),
        "[areas]\nids = [\"00\", \"01\"]"
    );
}

fn lf_to_crlf(s: &str) -> String {
    s.replace("\r\n", "\n").replace('\n', "\r\n")
}

/// The text differs only inside `region` (from its first marker to the start of its second, in the
/// old text), and everything but the edited keys parses to the same values.
fn only_inside(before: &str, after: &str, region: (&str, &str)) {
    let lo = before.find(region.0).unwrap();
    let hi = lo + before[lo..].find(region.1).unwrap();
    let start = before
        .bytes()
        .zip(after.bytes())
        .take_while(|(a, b)| a == b)
        .count();
    let end = before[start..]
        .bytes()
        .rev()
        .zip(after[start..].bytes().rev())
        .take_while(|(a, b)| a == b)
        .count();
    let changed_end = before.len() - end;
    assert!(
        lo <= start && changed_end <= hi,
        "the change ({start}..{changed_end}) lies outside {region:?} ({lo}..{hi})"
    );
    let mut a: toml::Table = before.parse().unwrap();
    let mut b: toml::Table = after.parse().unwrap();
    for t in [&mut a, &mut b] {
        for (outer, inner) in [("areas", "ids"), ("areas", "plans"), ("protected", "extra")] {
            if let Some(toml::Value::Table(x)) = t.get_mut(outer) {
                x.remove(inner);
            }
        }
    }
    assert_eq!(a, b, "values outside the edit changed");
}

#[test]
fn every_edit_stays_inside_what_it_edits() {
    let text = file(
        "ids = [\n  \"00\", # first\n  \"01\"\n]",
        &plans_header(&format!(
            "\"00\" = {{ path = \"docs/p0.md\", sha256 = \"{SHA_A}\" }}\n"
        )),
        "extra = [\"a/\"]",
    );
    let ids = ("ids = [", "plans_by");
    let extra = ("extra = [", "\n[gate]");
    let plans = ("[areas.plans]", "[protected]");
    only_inside(&text, &append_area(&text, "02").unwrap(), ids);
    only_inside(&text, &append_protected(&text, "b/").unwrap(), extra);
    let (added, _) = set_plan(&text, "01", &plan("docs/p1.md", SHA_B, None)).unwrap();
    only_inside(&text, &added, plans);
    let (replaced, _) = set_plan(&text, "00", &plan("docs/p1.md", SHA_B, None)).unwrap();
    only_inside(&text, &replaced, plans);
}

#[test]
fn set_plan_refuses_a_plans_table_with_no_header_of_its_own() {
    let text = file(
        r#"ids = ["00", "01", "02"]"#,
        &format!(
            "[areas.plans.\"00\"]\npath = \"a\"\nsha256 = \"{SHA_A}\"\n\n[areas.plans.\"02\"]\npath = \"c\"\nsha256 = \"{SHA_A}\"\n"
        ),
        "extra = []",
    );
    let e = set_plan(&text, "01", &plan("docs/p1.md", SHA_B, None)).unwrap_err();
    assert!(e.contains("areas.plans") && e.contains("header"), "{e}");
}

#[test]
fn set_plan_refuses_dotted_entries_in_an_inline_table() {
    let text = file(r#"ids = ["00", "01"]"#, "", "extra = []").replace(
        "plans_by = \"owner\"\n",
        &format!(
            "plans_by = \"owner\"\nplans = {{ \"00\".path = \"x\", \"00\".sha256 = \"{SHA_A}\" }}\n"
        ),
    );
    let p = plan("docs/p1.md", SHA_B, None);
    let e = set_plan(&text, "01", &p).unwrap_err();
    assert!(e.contains("areas.plans") && e.contains("dotted"), "{e}");
    let e = set_plan(&text, "00", &p).unwrap_err();
    assert!(
        e.contains("areas.plans.\"00\"") && e.contains("dotted"),
        "{e}"
    );
}

#[test]
fn a_comma_and_bracket_below_the_last_entry_do_not_take_the_new_one_outside() {
    let before = file("ids = [\n  \"00\",\n  \"01\"\n  ,]", "", "extra = []");
    let after = file(
        "ids = [\n  \"00\",\n  \"01\", \"zz\"\n  ,]",
        "",
        "extra = []",
    );
    assert_eq!(append_area(&before, "zz").unwrap(), after);
    let before = file(r#"ids = ["00"]"#, "", "extra = [\n  \"a\" # c\n  , ]");
    let after = file(
        r#"ids = ["00"]"#,
        "",
        "extra = [\n  \"a\", \"zz\" # c\n  , ]",
    );
    assert_eq!(append_protected(&before, "zz").unwrap(), after);
}

#[test]
fn an_area_id_is_checked_by_the_configs_own_rule() {
    let text = file(r#"ids = ["00"]"#, &plans_header(""), "extra = []");
    for id in ["a.lock", "a..b", "HEAD"] {
        let e = append_area(&text, id).unwrap_err();
        assert!(e.contains("areas.ids") && e.contains("worktree"), "{e}");
        let e = set_plan(&text, id, &plan("p", SHA_A, None)).unwrap_err();
        assert!(e.contains("areas.ids") && e.contains("worktree"), "{e}");
    }
}

#[test]
fn a_pattern_the_config_refuses_is_refused() {
    let text = file(r#"ids = ["00"]"#, "", "extra = []");
    let e = append_protected(&text, "").unwrap_err();
    assert!(e.contains("protected.extra"), "{e}");
}

#[test]
fn an_inline_areas_table_is_named_as_such() {
    let text = "areas = { ids = [\"00\"] }\n";
    let e = append_area(text, "01").unwrap_err();
    assert!(e.contains("inline table") && e.contains("[areas]"), "{e}");
    let e = set_plan(text, "00", &plan("p", SHA_A, None)).unwrap_err();
    assert!(e.contains("inline table"), "{e}");
}

#[test]
fn the_result_is_checked_against_the_intended_change() {
    let old = file(r#"ids = ["00"]"#, &plans_header(""), "extra = []");
    let good = append_area(&old, "01").unwrap();
    check_edit(&old, &good, &Edit::Area("01")).unwrap();
    // A wrong result: the id went to the wrong list, or another value changed, or no TOML.
    let wrong = old.replace("extra = []", "extra = [\"01\"]");
    let e = check_edit(&old, &wrong, &Edit::Area("01")).unwrap_err();
    assert!(e.contains("by hand"), "{e}");
    let wrong = good.replace("name = \"fctest\"", "name = \"other\"");
    assert!(check_edit(&old, &wrong, &Edit::Area("01")).is_err());
    let e = check_edit(&old, "[areas", &Edit::Area("01")).unwrap_err();
    assert!(e.contains("by hand"), "{e}");
    let p = plan("docs/p0.md", SHA_A, None);
    let (added, _) = set_plan(&old, "00", &p).unwrap();
    check_edit(&old, &added, &Edit::Plan("00", &p)).unwrap();
    assert!(check_edit(&old, &added, &Edit::Plan("01", &p)).is_err());
    let out = append_protected(&old, "x/").unwrap();
    check_edit(&old, &out, &Edit::Protected("x/")).unwrap();
    assert!(check_edit(&old, &out, &Edit::Protected("y/")).is_err());
}

/// The kept values keep their types and a list its order; a change that is missing is refused in
/// words that are true of it too.
#[test]
fn a_changed_type_or_order_or_a_missing_change_is_refused() {
    let old = file(r#"ids = ["00", "01"]"#, "", "extra = []");
    let good = append_area(&old, "02").unwrap();
    for (what, wrong) in [
        ("type", good.replace("format = 3", "format = \"3\"")),
        (
            "order",
            good.replace(r#"["00", "01", "02"]"#, r#"["01", "00", "02"]"#),
        ),
        (
            "place",
            good.replace(r#"["00", "01", "02"]"#, r#"["02", "00", "01"]"#),
        ),
        ("missing", old.clone()),
    ] {
        assert_ne!(wrong, good, "{what}");
        let e = check_edit(&old, &wrong, &Edit::Area("02")).unwrap_err();
        assert!(
            e.contains("did not give exactly the change asked for"),
            "{what}: {e}"
        );
    }
}

#[test]
fn areas_that_is_no_table_is_not_called_an_inline_table() {
    for text in ["areas = 5\n", "[[areas]]\nids = [\"00\"]\n"] {
        let e = append_area(text, "01").unwrap_err();
        assert!(
            e.contains("not written as an [areas] table") && !e.contains("inline"),
            "{e}"
        );
    }
}

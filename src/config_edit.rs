//! Edits to a build's config as text: add an area, add or replace a plan, add a protected path.
//!
//! The file holds the build's safety settings, so each edit changes exactly the bytes it was asked
//! to and no others: comments, blank lines, key order, line ends (LF or CRLF) and a missing final
//! newline stay as they are. The parser (`toml_edit`) only says where things are; the text is
//! spliced here. The functions refuse only what makes the edit itself wrong (an id already listed,
//! no such list, text that is not TOML); the caller checks the result with `config::parse_build`.

use crate::config::{ApprovedPlan, check_area_id};
use crate::protected::Pattern;
use toml_edit::{Array, Document, InlineTable, Item, Table, Value};

type Parsed<'a> = Document<&'a str>;

fn parse(text: &str) -> Result<Parsed<'_>, String> {
    Document::parse(text).map_err(|e| format!("the config is not TOML: {e}"))
}

/// A string as a TOML basic string, quoted and escaped.
fn quoted(s: &str) -> String {
    let mut out = String::from('"');
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if c.is_control() => out.push_str(&format!("\\u{:04X}", c as u32)),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

/// The index of the line end at or after `from`: the `\r` of a `\r\n`, the `\n`, or the end of text.
fn line_end(text: &str, from: usize) -> usize {
    match text[from..].find('\n') {
        Some(i) if from + i > 0 && text.as_bytes()[from + i - 1] == b'\r' => from + i - 1,
        Some(i) => from + i,
        None => text.len(),
    }
}

/// The line ending to write at `at`: the one the line has, else the file's first, else `\n`.
fn newline_at(text: &str, at: usize) -> &'static str {
    if text[at..].starts_with("\r\n") {
        "\r\n"
    } else if text[at..].starts_with('\n') || !text.contains("\r\n") {
        "\n"
    } else {
        "\r\n"
    }
}

/// The white space the line holding `pos` starts with.
fn indent_of(text: &str, pos: usize) -> &str {
    let start = text[..pos].rfind('\n').map_or(0, |i| i + 1);
    let rest = &text[start..];
    let len = rest.len() - rest.trim_start_matches([' ', '\t']).len();
    &rest[..len]
}

/// The index of the first thing that is not white space or a comment, from `from`.
fn skip_blank(text: &str, mut from: usize) -> usize {
    loop {
        let rest = &text[from..];
        let trimmed = rest.trim_start();
        from += rest.len() - trimmed.len();
        if trimmed.starts_with('#') {
            from = line_end(text, from);
        } else {
            return from;
        }
    }
}

fn splice(text: &str, at: usize, insert: &str) -> String {
    format!("{}{insert}{}", &text[..at], &text[at..])
}

/// The `[section]` table; a section written any other way, or missing, is refused by name.
fn section_table<'a>(doc: &'a Parsed<'_>, section: &str, key: &str) -> Result<&'a Table, String> {
    match doc.as_table().get(section) {
        Some(Item::Table(t)) => Ok(t),
        Some(Item::Value(Value::InlineTable(_))) => Err(format!(
            "{key}: [{section}] is written as an inline table, which this command cannot edit; \
             edit the file by hand"
        )),
        Some(_) => Err(format!(
            "{key}: {section} is not written as an [{section}] table; correct the file by hand"
        )),
        None => Err(format!("{key}: the config has no [{section}] table")),
    }
}

/// Add `literal` (already TOML) at the end of the list `section.key`, refusing a `value` already in it.
fn append_to_list(
    text: &str,
    section: &str,
    key: &str,
    value: &str,
    literal: &str,
    what: &str,
) -> Result<String, String> {
    let name = format!("{section}.{key}");
    let doc = parse(text)?;
    let Some(item) = section_table(&doc, section, &name)?.get(key) else {
        return Err(format!(
            "{name}: the config has no [{section}] {key} list to add the {what} to"
        ));
    };
    let Some(array): Option<&Array> = item.as_array() else {
        return Err(format!("{name} is not a list; it cannot take a {what}"));
    };
    if array.iter().any(|v| v.as_str() == Some(value)) {
        return Err(format!("{name}: \"{value}\" is already listed"));
    }
    let Some(span) = array.span() else {
        return Err(format!("{name}: its place in the text was not found"));
    };
    let close = span.end - 1;
    let Some(last) = array.iter().last().and_then(Value::span) else {
        // An empty list: the new entry goes just after `[`.
        return Ok(splice(text, span.start + 1, literal));
    };
    if !text[last.end..close].contains('\n') {
        // On one line with the last entry: `, "new"` straight after it, before any trailing comma.
        return Ok(splice(text, last.end, &format!(", {literal}")));
    }
    // Over several lines: a line of its own, as indented as the last entry's.
    let indent = indent_of(text, last.start).to_string();
    if array.trailing_comma() {
        let comma = skip_blank(text, last.end);
        if !text[comma + 1..close].contains('\n') {
            // The comma and `]` are on a line below: the new entry goes straight after the last.
            return Ok(splice(text, last.end, &format!(", {literal}")));
        }
        let at = line_end(text, comma + 1);
        let nl = newline_at(text, at);
        Ok(splice(text, at, &format!("{nl}{indent}{literal},")))
    } else {
        let at = line_end(text, last.end);
        let nl = newline_at(text, at);
        let with_line = splice(text, at, &format!("{nl}{indent}{literal}"));
        Ok(splice(&with_line, last.end, ","))
    }
}

/// Add `id` at the end of `[areas] ids`.
pub fn append_area(text: &str, id: &str) -> Result<String, String> {
    check_area_id(id)?;
    let out = append_to_list(text, "areas", "ids", id, &quoted(id), "area")?;
    check_edit(text, &out, &Edit::Area(id))?;
    Ok(out)
}

/// Add `pattern` at the end of `[protected] extra`.
pub fn append_protected(text: &str, pattern: &str) -> Result<String, String> {
    Pattern::parse(pattern).map_err(|e| format!("protected.extra: \"{pattern}\": {e}"))?;
    let out = append_to_list(
        text,
        "protected",
        "extra",
        pattern,
        &quoted(pattern),
        "protected path",
    )?;
    check_edit(text, &out, &Edit::Protected(pattern))?;
    Ok(out)
}

/// An entry's value: `{ path = ..., sha256 = ..., commit = ... }`, the commit only when there is one.
fn plan_value(plan: &ApprovedPlan) -> String {
    let mut s = format!(
        "{{ path = {}, sha256 = {}",
        quoted(&plan.path),
        quoted(&plan.sha256)
    );
    if let Some(commit) = &plan.commit {
        s.push_str(&format!(", commit = {}", quoted(commit)));
    }
    s.push_str(" }");
    s
}

/// The plan an existing inline entry holds.
fn read_entry(area: &str, entry: &InlineTable) -> Result<ApprovedPlan, String> {
    let field = |name: &str| -> Result<Option<String>, String> {
        match entry.get(name) {
            None => Ok(None),
            Some(v) => v.as_str().map(|s| Some(s.to_string())).ok_or_else(|| {
                format!("areas.plans.\"{area}\": {name} is not a string; fix the entry by hand")
            }),
        }
    };
    let need = |name: &str| {
        field(name)?.ok_or_else(|| {
            format!("areas.plans.\"{area}\": the entry has no {name}; fix it by hand")
        })
    };
    Ok(ApprovedPlan {
        path: need("path")?,
        sha256: need("sha256")?,
        commit: field("commit")?,
    })
}

/// Add the area's entry to `[areas.plans]`, or replace the one it has; the replaced entry is
/// returned. The table may be a `[areas.plans]` header or an inline table (`plans = {}` under
/// `[areas]`); an entry may be replaced only when it is an inline table. Dotted keys
/// (`plans."00" = ...`) and an entry that is a table of its own are refused, by name.
pub fn set_plan(
    text: &str,
    area: &str,
    plan: &ApprovedPlan,
) -> Result<(String, Option<ApprovedPlan>), String> {
    check_area_id(area)?;
    let (out, old) = splice_plan(text, area, plan)?;
    check_edit(text, &out, &Edit::Plan(area, plan))?;
    Ok((out, old))
}

/// Replace an inline entry's value in the text, returning the plan it held.
fn replace_entry(
    text: &str,
    area: &str,
    entry: Option<&InlineTable>,
    value: &str,
    not_inline: &str,
) -> Result<(String, Option<ApprovedPlan>), String> {
    let key = format!("areas.plans.\"{area}\"");
    let Some(entry) = entry else {
        return Err(not_inline.to_string());
    };
    if entry.is_dotted() {
        return Err(format!(
            "{key} is written with dotted keys; replace it by hand, or write it as \
             \"{area}\" = {{ path = ..., sha256 = ... }}"
        ));
    }
    let old = read_entry(area, entry)?;
    let Some(span) = entry.span() else {
        return Err(format!("{key}: its place in the text was not found"));
    };
    let out = format!("{}{value}{}", &text[..span.start], &text[span.end..]);
    Ok((out, Some(old)))
}

fn splice_plan(
    text: &str,
    area: &str,
    plan: &ApprovedPlan,
) -> Result<(String, Option<ApprovedPlan>), String> {
    let doc = parse(text)?;
    let areas = section_table(&doc, "areas", "areas.plans")?;
    let Some(plans) = areas.get("plans") else {
        return Err(
            "areas.plans: the config has no [areas.plans] table to add the plan to; add the \
             table first (plans_by = \"owner\" needs it)"
                .to_string(),
        );
    };
    let value = plan_value(plan);
    let key = format!("areas.plans.\"{area}\"");
    let not_inline = format!(
        "{key} is written as a table of its own; replace it by hand, or write it as \
         \"{area}\" = {{ path = ..., sha256 = ... }}"
    );
    match plans {
        Item::Table(t) if t.is_dotted() => Err(
            "areas.plans is written as dotted keys under [areas]; rewrite it as a [areas.plans] \
             table first"
                .to_string(),
        ),
        Item::Table(t) => {
            let header = t.span().filter(|_| !t.is_implicit());
            let Some(header) = header else {
                return Err(
                    "areas.plans has no [areas.plans] header of its own (only its entries' \
                     tables); add the header first"
                        .to_string(),
                );
            };
            if let Some(existing) = t.get(area) {
                return replace_entry(text, area, existing.as_inline_table(), &value, &not_inline);
            }
            let line = format!("{} = {value}", quoted(area));
            // After the last inline entry's line, else after the header's line.
            let last = t
                .iter()
                .filter(|(_, v)| v.is_value())
                .filter_map(|(_, v)| v.span())
                .max_by_key(|s| s.end);
            let (anchor, indent) = match last {
                Some(s) => (s.end, indent_of(text, s.start).to_string()),
                None => (header.end, String::new()),
            };
            let at = line_end(text, anchor);
            let nl = newline_at(text, at);
            Ok((splice(text, at, &format!("{nl}{indent}{line}")), None))
        }
        Item::Value(Value::InlineTable(t)) => {
            if let Some(existing) = t.get(area) {
                return replace_entry(text, area, existing.as_inline_table(), &value, &not_inline);
            }
            if t.iter()
                .any(|(_, v)| v.as_inline_table().is_some_and(InlineTable::is_dotted))
            {
                return Err(
                    "areas.plans has entries written with dotted keys; rewrite them as \
                     \"<area>\" = { path = ..., sha256 = ... } first"
                        .to_string(),
                );
            }
            let Some(span) = t.span() else {
                return Err("areas.plans: its place in the text was not found".to_string());
            };
            let entry = format!("{} = {value}", quoted(area));
            let last = t.iter().filter_map(|(_, v)| v.span()).max_by_key(|s| s.end);
            let out = match last {
                Some(s) => splice(text, s.end, &format!(", {entry}")),
                None => {
                    let inner = &text[span.start + 1..span.end - 1];
                    if inner.trim().is_empty() {
                        format!("{}{{ {entry} }}{}", &text[..span.start], &text[span.end..])
                    } else {
                        splice(text, span.start + 1, &format!(" {entry}"))
                    }
                }
            };
            Ok((out, None))
        }
        _ => Err("areas.plans is neither a table nor an inline table".to_string()),
    }
}

/// The change an edit was asked to make.
pub enum Edit<'a> {
    /// An id at the end of `areas.ids`.
    Area(&'a str),
    /// The area's entry in `areas.plans`.
    Plan(&'a str, &'a ApprovedPlan),
    /// A pattern at the end of `protected.extra`.
    Protected(&'a str),
}

/// Check an edit's result by its values: the old file's, plus exactly the intended change and
/// nothing else. A result that does not parse, or differs in any other way, means the file is
/// written in a form this editor does not handle, and is refused rather than returned.
pub fn check_edit(old: &str, new: &str, edit: &Edit) -> Result<(), String> {
    let by_hand = "the file is written in a form this command cannot edit; edit it by hand";
    let (Ok(old), Ok(new)) = (old.parse::<toml::Table>(), new.parse::<toml::Table>()) else {
        return Err(format!("the edit does not give valid TOML: {by_hand}"));
    };
    let mut expected = old;
    let done = match edit {
        Edit::Area(id) => push_string(&mut expected, "areas", "ids", id),
        Edit::Protected(pattern) => push_string(&mut expected, "protected", "extra", pattern),
        Edit::Plan(area, plan) => {
            let mut entry = toml::Table::new();
            entry.insert("path".into(), plan.path.clone().into());
            entry.insert("sha256".into(), plan.sha256.clone().into());
            if let Some(commit) = &plan.commit {
                entry.insert("commit".into(), commit.clone().into());
            }
            match expected
                .get_mut("areas")
                .and_then(toml::Value::as_table_mut)
                .and_then(|a| a.get_mut("plans"))
                .and_then(toml::Value::as_table_mut)
            {
                Some(plans) => {
                    plans.insert((*area).to_string(), entry.into());
                    true
                }
                None => false,
            }
        }
    };
    if done && expected == new {
        Ok(())
    } else {
        Err(format!(
            "the edit did not give exactly the change asked for: {by_hand}"
        ))
    }
}

fn push_string(root: &mut toml::Table, section: &str, key: &str, value: &str) -> bool {
    match root
        .get_mut(section)
        .and_then(toml::Value::as_table_mut)
        .and_then(|t| t.get_mut(key))
        .and_then(toml::Value::as_array_mut)
    {
        Some(list) => {
            list.push(value.into());
            true
        }
        None => false,
    }
}

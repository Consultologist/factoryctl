//! Edits to a build's config as text: add an area, add or replace a plan, add a protected path.
//!
//! The file holds the build's safety settings, so each edit changes exactly the bytes it was asked
//! to and no others: comments, blank lines, key order, line ends (LF or CRLF) and a missing final
//! newline stay as they are. The parser (`toml_edit`) only says where things are; the text is
//! spliced here. The functions refuse only what makes the edit itself wrong (an id already listed,
//! no such list, text that is not TOML); the caller checks the result with `config::parse_build`.

use crate::config::{ApprovedPlan, valid_name};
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

fn table_of<'a>(doc: &'a Parsed<'_>, section: &str) -> Option<&'a Table> {
    doc.as_table().get(section).and_then(Item::as_table)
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
    let Some(item) = table_of(&doc, section).and_then(|t| t.get(key)) else {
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
    if !valid_name(id) {
        return Err(format!(
            "areas.ids: \"{id}\" is not an area id; an id matches [A-Za-z0-9][A-Za-z0-9._-]*"
        ));
    }
    append_to_list(text, "areas", "ids", id, &quoted(id), "area")
}

/// Add `pattern` at the end of `[protected] extra`.
pub fn append_protected(text: &str, pattern: &str) -> Result<String, String> {
    append_to_list(
        text,
        "protected",
        "extra",
        pattern,
        &quoted(pattern),
        "protected path",
    )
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
    if !valid_name(area) {
        return Err(format!(
            "areas.plans: \"{area}\" is not an area id; an id matches [A-Za-z0-9][A-Za-z0-9._-]*"
        ));
    }
    let doc = parse(text)?;
    let Some(areas) = table_of(&doc, "areas") else {
        return Err("areas.plans: the config has no [areas] table".to_string());
    };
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
            let Some(header) = t.span() else {
                return Err(
                    "areas.plans has no [areas.plans] header of its own (only its entries' \
                     tables); add the header first"
                        .to_string(),
                );
            };
            if let Some(existing) = t.get(area) {
                let Some(entry) = existing.as_inline_table() else {
                    return Err(not_inline);
                };
                let old = read_entry(area, entry)?;
                let Some(span) = entry.span() else {
                    return Err(format!("{key}: its place in the text was not found"));
                };
                let out = format!("{}{value}{}", &text[..span.start], &text[span.end..]);
                return Ok((out, Some(old)));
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
                let Some(entry) = existing.as_inline_table() else {
                    return Err(not_inline);
                };
                let old = read_entry(area, entry)?;
                let Some(span) = entry.span() else {
                    return Err(format!("{key}: its place in the text was not found"));
                };
                let out = format!("{}{value}{}", &text[..span.start], &text[span.end..]);
                return Ok((out, Some(old)));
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

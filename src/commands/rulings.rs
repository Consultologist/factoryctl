//! `factoryctl rulings <build> [<area>]`: the owner's comments on each area's issue, each with
//! whether a finished session read it, by the same comparison the gate makes (exact comments
//! against `comments.json`, never times). Read-only.

use super::{Read, plain};
use crate::config::BuildConfig;
use crate::gate::{Rulings, rulings_of};
use crate::github::Gh;
use crate::github::area::{area_issues, merged_area_pr, numbers};
use crate::github::comments::{IssueLook, is_owner, look};
use crate::state::StatePaths;
use crate::state::comments::{AreaRecord, Change, Record};
use std::io::Write;

pub fn run(
    cfg: &BuildConfig,
    paths: &StatePaths,
    gh: &dyn Gh,
    driver_running: Result<bool, String>,
    user: &str,
    area: Option<&str>,
    out: &mut dyn Write,
) -> Result<(), String> {
    let areas: Vec<&String> = match area {
        None => cfg.areas.ids.iter().collect(),
        Some(a) => match cfg.areas.ids.iter().find(|i| *i == a) {
            Some(i) => vec![i],
            None => {
                return Err(format!(
                    "Build {} has no area {a}. Its areas are: {}.",
                    cfg.name,
                    cfg.areas.ids.join(", ")
                ));
            }
        },
    };
    let io = |e: std::io::Error| e.to_string();
    let next = match &driver_running {
        Ok(true) => "a driver is running; the next session reads it".to_string(),
        Ok(false) => "no driver is running; the next session reads it".to_string(),
        Err(why) => format!("whether a driver is running is unknown ({why})"),
    };
    // A record that cannot be read says so; it is never taken for "nothing read".
    let record: Result<Record, String> = Read::from_state(Record::load(paths)).value(user);
    let owner = &cfg.gate.owner;
    for a in areas {
        let issues = match area_issues(gh, cfg, a) {
            Ok(i) => i,
            Err(e) => {
                writeln!(out, "Area {a}: could not read: {}", plain(&e.to_string())).map_err(io)?;
                continue;
            }
        };
        let issue = match issues.as_slice() {
            [] => {
                writeln!(out, "Area {a}: no issue yet").map_err(io)?;
                continue;
            }
            [one] => one,
            several => {
                writeln!(
                    out,
                    "Area {a}: issues {} all match; the run stops for the owner: retitle all but \
                     one, or take the area label off",
                    numbers(several)
                )
                .map_err(io)?;
                continue;
            }
        };
        let now = match look(gh, cfg, issue.number) {
            Ok(l) => l,
            Err(e) => {
                writeln!(
                    out,
                    "Area {a} (issue #{}): could not read: {}",
                    issue.number,
                    plain(&e.to_string())
                )
                .map_err(io)?;
                continue;
            }
        };
        writeln!(out, "Area {a} (issue #{}):", issue.number).map_err(io)?;
        // The driver's own test of a built area (`driver/watch.rs`): it no longer watches the
        // area and has dropped its record, so there is nothing to compare the comments with.
        if issue.labels.contains(&cfg.labels.built) {
            let note = match merged_area_pr(gh, cfg, a) {
                Ok(Some(n)) => Some(format!("built (PR #{n}); no longer watched")),
                Ok(None) => None,
                Err(e) => Some(format!(
                    "could not tell whether built ({})",
                    plain(&e.to_string())
                )),
            };
            if let Some(note) = note {
                writeln!(out, "  {note}").map_err(io)?;
                owner_comments(out, &now, owner, "")?;
                continue;
            }
        }
        let rec = match &record {
            Ok(r) => r.area(a),
            Err(why) => {
                owner_comments(out, &now, owner, &format!("unknown whether read ({why})  "))?;
                writeln!(
                    out,
                    "  the gate holds this area's merge until the record can be read"
                )
                .map_err(io)?;
                continue;
            }
        };
        for line in lines(&rec, issue.number, &now, owner) {
            writeln!(out, "  {line}").map_err(io)?;
        }
        match rulings_of(&rec, std::slice::from_ref(issue), &now, owner) {
            Rulings::Read => {}
            Rulings::Unread(_) => {
                writeln!(out, "  the gate holds this area's merge until read: {next}")
                    .map_err(io)?;
            }
            Rulings::Changed { .. } => {
                writeln!(
                    out,
                    "  the run stops for the owner (comments_changed): if you accept the change, \
                     `factoryctl accept comments {} {a}`",
                    cfg.name
                )
                .map_err(io)?;
            }
            Rulings::Ambiguous(text) => writeln!(out, "  {}", plain(&text)).map_err(io)?,
        }
    }
    Ok(())
}

/// One line per owner comment on the issue (id, `state`, first line) with no comparison against
/// a record: the built-area and record-error paths have none to make. `state` is empty or ends
/// in two spaces.
fn owner_comments(
    out: &mut dyn Write,
    now: &IssueLook,
    owner: &str,
    state: &str,
) -> Result<(), String> {
    for c in now.comments.iter().filter(|c| is_owner(&c.author, owner)) {
        writeln!(out, "  {}  {state}{}", c.id, first_line(&c.body)).map_err(|e| e.to_string())?;
    }
    Ok(())
}

/// The first line of a comment that holds text, escaped.
fn first_line(body: &str) -> String {
    plain(
        body.lines()
            .find(|l| !l.trim().is_empty())
            .unwrap_or("")
            .trim(),
    )
}

/// One line per owner comment (by id, with its state and first line), then one per recorded
/// comment that has gone and per deletion event that stops.
fn lines(rec: &AreaRecord, issue: u64, now: &IssueLook, owner: &str) -> Vec<String> {
    let changes = match rec.compare(Some(issue), now, owner) {
        Ok(_) => Vec::new(),
        Err(c) => c,
    };
    let mut out = Vec::new();
    let mine: Vec<_> = now
        .comments
        .iter()
        .filter(|c| is_owner(&c.author, owner))
        .collect();
    if mine.is_empty() && rec.comments.is_empty() {
        out.push("no comments from the owner".to_string());
    }
    for c in &mine {
        let change = changes.iter().find(|ch| ch.comment() == Some(c.id));
        let known = rec.comments.iter().find(|k| k.id == c.id);
        let state = match change {
            Some(Change::EditedBy { by, .. }) => match by.iter().find_map(|b| b.clone()) {
                Some(login) if by.iter().all(Option::is_some) => {
                    format!("changed by {}", plain(&login))
                }
                _ => "changed, not known by whom".to_string(),
            },
            Some(Change::TooManyEdits { .. }) | Some(Change::Unexplained { .. }) => {
                "changed, not known by whom".to_string()
            }
            Some(_) => "changed".to_string(),
            None => match known {
                Some(k) if k.same(c) && k.read => "read".to_string(),
                Some(k) if !k.same(c) => "edited by you, not yet read".to_string(),
                _ => "not yet read".to_string(),
            },
        };
        out.push(format!("{}  {state}  {}", c.id, first_line(&c.body)));
    }
    for ch in &changes {
        match ch {
            Change::Missing { comment } => {
                let was = rec
                    .comments
                    .iter()
                    .find(|k| k.id == *comment)
                    .map(|k| first_line(&k.body))
                    .unwrap_or_default();
                out.push(format!("{comment}  gone  {was}"));
            }
            Change::Deleted { .. } | Change::IssueChanged { .. } | Change::IssueClosed { .. } => {
                out.push(plain(&ch.describe()));
            }
            _ => {}
        }
    }
    out
}

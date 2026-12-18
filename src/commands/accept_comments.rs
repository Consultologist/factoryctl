//! `factoryctl accept comments <build> <area>`: the owner confirms a change to their comments
//! that stopped the run (`comments_changed`) (0.2.0, Task 14; docs/04).
//!
//! As the driver user, at a terminal only, and refused while a driver runs: it holds the run lock
//! throughout. It shows each change (the id and link, who did it if known, the recorded text and
//! the present text or "deleted", control characters escaped), asks, then reads GitHub again and
//! saves only if it is exactly what was shown. An edited comment becomes known and unread; a
//! missing one is removed, so its ruling no longer holds a merge; a new issue's comments are all
//! unread.

use super::accept::Confirm;
use super::{Env, hidden, plain};
use crate::events::Event;
use crate::github::Gh;
use crate::github::area::{AreaIssue, area_issues, numbers};
use crate::github::comments::{Comment, IssueLook, look};
use crate::state::comments::{AreaRecord, Change, Record};
use crate::state::{RunLock, StateError};
use std::io::Write;

/// What GitHub holds of the area now: its issue (one at most) and what was read of it.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Now {
    issue: Option<u64>,
    look: IssueLook,
}

/// Reads the area's issue and its comments. Several issues, or a closed one, cannot be accepted
/// here: the `Err` says what to do.
fn read_now(env: &Env, gh: &dyn Gh, area: &str) -> Result<Now, String> {
    let cfg = env.cfg;
    let issues: Vec<AreaIssue> = area_issues(gh, cfg, area)
        .map_err(|e| format!("finding the issue of area {area}: {e}; nothing was saved"))?;
    if issues.len() > 1 {
        return Err(format!(
            "issues {} all match area {area}: this command cannot choose; retitle all but one, \
             or take the area label off, then run the build again (nothing was saved)",
            numbers(&issues)
        ));
    }
    let issue = issues.first();
    if let Some(i) = issue
        && !i.open
    {
        return Err(format!(
            "the area's issue #{} is closed: reopen it if it is still the area's, then run the \
             build again (nothing was saved)",
            i.number
        ));
    }
    let look = match issue {
        Some(i) => look(gh, cfg, i.number).map_err(|e| {
            format!(
                "reading the comments on issue #{}: {e}; nothing was saved",
                i.number
            )
        })?,
        None => IssueLook::default(),
    };
    Ok(Now {
        issue: issue.map(|i| i.number),
        look,
    })
}

pub fn run(
    env: &Env,
    gh: &dyn Gh,
    area: &str,
    confirm: Confirm,
    out: &mut dyn Write,
    err: &mut dyn Write,
) -> Result<(), String> {
    let cfg = env.cfg;
    let build = &cfg.name;
    env.require_driver_user(&format!("accept comments {build} {area}"))?;
    if !cfg.areas.ids.iter().any(|a| a == area) {
        return Err(format!(
            "build {build} has no area {area}; its areas are: {}",
            cfg.areas.ids.join(", ")
        ));
    }
    let Confirm::Ask(input) = confirm else {
        return Err(format!(
            "a change to the owner's comments is accepted only on confirmation at a terminal: \
             run `factoryctl accept comments {build} {area}` on a terminal; nothing was saved"
        ));
    };
    // Held until the end, so no driver starts while the record is being changed.
    let _lock = match RunLock::acquire_in(env.lock_dir, build) {
        Ok(l) => l,
        Err(StateError::Locked { .. }) => {
            return Err(format!(
                "a driver of build {build} is running: stop it first (`factoryctl stop session \
                 {build}`), then accept; nothing was saved"
            ));
        }
        Err(e) => return Err(format!("the run lock: {e}; nothing was saved")),
    };
    let record = Record::load(env.paths).map_err(|e| e.to_string())?;
    let rec = record.area(area);
    let owner = &cfg.gate.owner;
    let w = |e: std::io::Error| e.to_string();
    let shown = read_now(env, gh, area)?;
    let mut changes = match rec.compare(shown.issue, &shown.look, owner) {
        Ok(_) => {
            writeln!(
                out,
                "Nothing changed on area {area}'s issue since it was recorded: nothing to accept."
            )
            .map_err(w)?;
            return Ok(());
        }
        Err(c) => c,
    };
    // Another issue: its own changes (edits by others, deletions) are shown and accepted too,
    // never saved unseen.
    if changes
        .iter()
        .any(|c| matches!(c, Change::IssueChanged { now: Some(_), .. }))
        && let Err(more) = AreaRecord::default().compare(shown.issue, &shown.look, owner)
    {
        changes.extend(more);
    }
    let accepted = match rec.accept(shown.issue, &shown.look, owner) {
        Ok(r) => r,
        Err(refused) => {
            let text: Vec<String> = refused.iter().map(Change::describe).collect();
            return Err(format!(
                "these cannot be accepted, and nothing was saved: {}",
                plain(&text.join("; "))
            ));
        }
    };
    show(env, area, &rec, &shown, &changes, out).map_err(w)?;
    write!(out, "Accept these changes? [y/N] ").map_err(w)?;
    out.flush().map_err(w)?;
    let mut answer = String::new();
    input.read_line(&mut answer).map_err(w)?;
    let answer = answer.trim();
    if !(answer.eq_ignore_ascii_case("y") || answer.eq_ignore_ascii_case("yes")) {
        return Err("not accepted: nothing was saved".into());
    }
    // GitHub again: saved only if it is exactly what was shown.
    let again = read_now(env, gh, area)?;
    if again != shown {
        return Err(format!(
            "area {area}'s issue changed on GitHub after it was shown: nothing was saved. Run \
             `factoryctl accept comments {build} {area}` again to see it as it is now."
        ));
    }
    let mut next = record.clone();
    next.areas.insert(area.to_string(), accepted);
    next.save(env.paths).map_err(|e| e.to_string())?;
    let ids = accepted_ids(&changes);
    env.record(
        Event::CommentsAccepted {
            area: area.to_string(),
            ids,
        },
        err,
    )
    .map_err(|e| {
        format!("the changes were accepted and saved, but the event could not be written: {e}")
    })?;
    writeln!(
        out,
        "Accepted. Run the build again: `factoryctl run background {build}`."
    )
    .map_err(w)
}

/// The ids the event names: comments by id, deletion events by id, issues as `#<n>`.
fn accepted_ids(changes: &[Change]) -> Vec<String> {
    changes
        .iter()
        .map(|c| match c {
            Change::Deleted { event, .. } => event.clone(),
            Change::IssueChanged { was, now } => match now {
                Some(n) => format!("#{was}->#{n}"),
                None => format!("#{was}"),
            },
            Change::IssueClosed { issue } => format!("#{issue}"),
            other => other.comment().map(|i| i.to_string()).unwrap_or_default(),
        })
        .collect()
}

/// Where two different texts first differ: the character index (from 0), and the code points of
/// a few characters around it in each, as `U+XXXX`. Independent of [`hidden`]'s table, so a
/// change can never look like none, even made with a character the table misses or a look-alike
/// letter.
pub fn first_difference(recorded: &str, present: &str) -> String {
    let a: Vec<char> = recorded.chars().collect();
    let b: Vec<char> = present.chars().collect();
    let at = a
        .iter()
        .zip(&b)
        .position(|(x, y)| x != y)
        .unwrap_or(a.len().min(b.len()));
    let around = |t: &[char]| {
        let from = at.saturating_sub(3);
        let to = (at + 4).min(t.len());
        let shown: Vec<String> = t
            .get(from..to)
            .unwrap_or_default()
            .iter()
            .map(|c| format!("U+{:04X}", *c as u32))
            .collect();
        if shown.is_empty() {
            "(the text ends)".to_string()
        } else {
            shown.join(" ")
        }
    };
    format!(
        "the texts first differ at character {at}: recorded {}; present {}",
        around(&a),
        around(&b)
    )
}

/// `text` without the characters that are not seen ([`hidden`]).
fn visible(text: &str) -> String {
    text.chars().filter(|c| !hidden(*c)).collect()
}

/// Text from GitHub as shown: every control character but newline and tab made visible, each
/// line indented.
fn shown_text(text: &str) -> String {
    plain(text)
        .lines()
        .map(|l| format!("      | {l}"))
        .collect::<Vec<_>>()
        .join("\n")
}

/// Prints each change, with what the owner needs to judge it.
fn show(
    env: &Env,
    area: &str,
    rec: &AreaRecord,
    now: &Now,
    changes: &[Change],
    out: &mut dyn Write,
) -> std::io::Result<()> {
    let cfg = env.cfg;
    let link = |issue: u64, id: u64| {
        format!(
            "https://github.com/{}/issues/{issue}#issuecomment-{id}",
            cfg.repository
        )
    };
    writeln!(
        out,
        "Changes to the owner's comments on area {area}'s issue, by someone other than {}:",
        cfg.gate.owner
    )?;
    for c in changes {
        writeln!(out, "  - {}", plain(&c.describe()))?;
        if let Some(id) = c.comment() {
            let issue = now.issue.or(rec.issue).unwrap_or_default();
            writeln!(out, "    {}", link(issue, id))?;
            let recorded = rec.comments.iter().find(|k| k.id == id);
            match recorded {
                Some(k) => writeln!(out, "    recorded text:\n{}", shown_text(&k.body))?,
                None => writeln!(out, "    recorded text: none (not recorded before)")?,
            }
            match now.look.comments.iter().find(|x: &&Comment| x.id == id) {
                Some(x) => {
                    writeln!(out, "    present text:\n{}", shown_text(&x.body))?;
                    if let Some(k) = recorded
                        && k.body != x.body
                    {
                        if visible(&k.body) == visible(&x.body) {
                            writeln!(
                                out,
                                "    the two texts differ only by characters that are not seen \
                                 (shown above as \\u{{XXXX}}): they can make it read differently"
                            )?;
                        } else if plain(&k.body) == plain(&x.body) {
                            writeln!(out, "    the two texts differ but print alike")?;
                        }
                        writeln!(out, "    {}", first_difference(&k.body, &x.body))?;
                    }
                }
                None => writeln!(
                    out,
                    "    present text: deleted. Once accepted, its ruling no longer holds a merge."
                )?,
            }
        }
        if let Change::IssueChanged { was, .. } = c {
            if rec.comments.is_empty() {
                writeln!(out, "    issue #{was} held no ruling of the owner's")?;
            } else {
                writeln!(
                    out,
                    "    once accepted, these rulings recorded on issue #{was} no longer hold a merge:"
                )?;
                for k in &rec.comments {
                    writeln!(out, "    comment {}:\n{}", k.id, shown_text(&k.body))?;
                }
            }
            if now.issue.is_some() {
                writeln!(
                    out,
                    "    the new issue's comments by the owner are all unread until a session reads \
                     them"
                )?;
            }
        }
    }
    writeln!(
        out,
        "If you did not expect a change, do not accept it: look at what the session did, put the \
         comment right, then accept that. Putting it right does not remove the other account's \
         edit from the history, so it still needs accepting."
    )
}

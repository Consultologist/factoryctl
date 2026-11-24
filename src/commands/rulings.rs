//! `factoryctl rulings <build> [<area>]`: the owner's comments on each area issue, oldest first,
//! each marked read or not yet read against the area's last session start. Read-only.

use super::{Read, plain};
use crate::config::BuildConfig;
use crate::events::rfc3339;
use crate::github::Gh;
use crate::github::area::{area_issue, owner_comments};
use crate::state::StatePaths;
use std::io::Write;
use time::OffsetDateTime;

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
    for a in areas {
        let issue = match area_issue(gh, cfg, a) {
            Ok(Some(i)) => i,
            Ok(None) => {
                writeln!(out, "Area {a}: no issue yet").map_err(io)?;
                continue;
            }
            Err(e) => {
                writeln!(out, "Area {a}: could not read: {}", plain(&e.to_string())).map_err(io)?;
                continue;
            }
        };
        let comments = match owner_comments(gh, cfg, issue.number) {
            Ok(c) => c,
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
        // No session yet: every comment is unread. A folder that cannot be read says so; it
        // is never taken for "no session".
        let started: Result<Option<OffsetDateTime>, String> =
            Read::from_io(&paths.logs(), paths.session_logs(Some(a)))
                .value(user)
                .map(|l| l.last().map(|(t, _)| *t));
        writeln!(out, "Area {a} (issue #{}):", issue.number).map_err(io)?;
        if comments.is_empty() {
            writeln!(out, "  no comments from the owner").map_err(io)?;
            continue;
        }
        let mut unread = false;
        for (created, updated, first) in &comments {
            let mark: String = match &started {
                Ok(Some(t)) if updated <= t => "read".to_string(),
                Ok(_) => {
                    unread = true;
                    "not yet read".to_string()
                }
                Err(why) => {
                    unread = true;
                    format!("unknown whether read ({why})")
                }
            };
            let edited = if updated != created {
                format!(", edited {}", rfc3339(*updated))
            } else {
                String::new()
            };
            writeln!(
                out,
                "  {}{edited}  {mark}  {}",
                rfc3339(*created),
                plain(first)
            )
            .map_err(io)?;
        }
        if unread {
            writeln!(out, "  the gate holds this area's merge until read: {next}").map_err(io)?;
        }
    }
    Ok(())
}

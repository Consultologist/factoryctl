//! `factoryctl grant sessions <build> <area> --count <n>` and, from 0.2.0 (Task 11), `factoryctl
//! grant wait <build> <area> --hours <n>`. Each changes only its own count: a grant of sessions
//! never changes the area's waiting, nor a grant of waiting its sessions.

use super::Env;
use crate::events::Event;
use crate::state::{Counts, StateError};
use std::io::Write;

pub fn sessions(
    env: &Env,
    area: &str,
    count: u32,
    out: &mut dyn Write,
    err: &mut dyn Write,
) -> Result<(), String> {
    let build = &env.cfg.name;
    env.require_driver_user(&format!("grant sessions {build} {area} --count {count}"))?;
    if !env.cfg.areas.ids.iter().any(|a| a == area) {
        return Err(format!(
            "Build {build} has no area {area}. Its areas are: {}.",
            env.cfg.areas.ids.join(", ")
        ));
    }
    if count < 1 {
        return Err("--count must be a positive number.".to_string());
    }
    env.paths
        .ensure()
        .map_err(|e| format!("{}: {e}", env.paths.dir.display()))?;
    let granted = Counts::update(env.paths, |c| {
        c.grant(area, count);
        Ok::<_, StateError>(c.granted(area))
    })
    .map_err(|e| e.to_string())?;
    // The grant is made: a failed event write must not read as a grant that did not happen.
    env.record(
        Event::SessionsGranted {
            area: area.to_string(),
            count,
        },
        err,
    )
    .map_err(|e| {
        format!(
            "granted {count} more sessions to area {area} ({granted} in all), but the event \
             could not be written: {e}"
        )
    })?;
    writeln!(
        out,
        "Area {area} of build {build} has {count} more sessions ({granted} granted in all), \
         beyond max_sessions."
    )
    .map_err(|e| e.to_string())
}

/// `grant wait`: `hours` (1 to 720) more of waiting on usage limits, outages and sign-in retries
/// for `area`, beyond `limit_wait_hours`, added to its `wait_granted_minutes`. As the driver user,
/// under the counts lock, as `grant sessions`.
pub fn wait(
    env: &Env,
    area: &str,
    hours: u32,
    out: &mut dyn Write,
    err: &mut dyn Write,
) -> Result<(), String> {
    let build = &env.cfg.name;
    env.require_driver_user(&format!("grant wait {build} {area} --hours {hours}"))?;
    if !env.cfg.areas.ids.iter().any(|a| a == area) {
        return Err(format!(
            "Build {build} has no area {area}. Its areas are: {}.",
            env.cfg.areas.ids.join(", ")
        ));
    }
    if !(1..=720).contains(&hours) {
        return Err("--hours must be a whole number from 1 to 720.".to_string());
    }
    env.paths
        .ensure()
        .map_err(|e| format!("{}: {e}", env.paths.dir.display()))?;
    let cap = env.cfg.sessions.limit_wait_hours;
    let left = Counts::update(env.paths, |c| {
        c.grant_wait(area, hours * 60);
        Ok::<_, StateError>(c.wait_left(area, cap))
    })
    .map_err(|e| e.to_string())?;
    env.record(
        Event::WaitGranted {
            area: area.to_string(),
            hours,
        },
        err,
    )
    .map_err(|e| {
        format!(
            "granted {hours} more hours of waiting to area {area}, but the event could not be \
             written: {e}"
        )
    })?;
    writeln!(
        out,
        "Area {area} of build {build} may wait {hours} more hours on usage limits, outages and \
         sign-in retries ({} left in all).",
        crate::events::minutes_text(left)
    )
    .map_err(|e| e.to_string())
}

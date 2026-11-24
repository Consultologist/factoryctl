//! `factoryctl grant sessions <build> <area> --count <n>`.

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
    env.record(
        Event::SessionsGranted {
            area: area.to_string(),
            count,
        },
        err,
    )?;
    writeln!(
        out,
        "Area {area} of build {build} has {count} more sessions ({granted} granted in all), \
         beyond max_sessions."
    )
    .map_err(|e| e.to_string())
}

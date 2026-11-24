//! `factoryctl accept config <build>`.

use super::Env;
use crate::events::Event;
use crate::state::write_atomic;
use std::io::Write;

pub fn config(env: &Env, out: &mut dyn Write, err: &mut dyn Write) -> Result<(), String> {
    let build = &env.cfg.name;
    env.require_driver_user(&format!("accept config {build}"))?;
    env.paths
        .ensure()
        .map_err(|e| format!("{}: {e}", env.paths.dir.display()))?;
    let file = env.paths.accept_config();
    write_atomic(&file, b"accept\n").map_err(|e| format!("{}: {e}", file.display()))?;
    // The request is written: a failed event write must not read as one that was not.
    env.record(Event::ConfigAcceptRequested {}, err).map_err(|e| {
        format!(
            "the accept request for build {build} was written (it applies at the next session), \
             but the event could not be written: {e}"
        )
    })?;
    writeln!(
        out,
        "Accepted: at the next session of build {build} the build user's configuration \
         becomes the new baseline (the changed paths are printed then)."
    )
    .map_err(|e| e.to_string())
}

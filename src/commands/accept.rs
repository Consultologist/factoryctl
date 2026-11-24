//! `factoryctl accept config <build>`.

use super::Env;
use crate::events::Event;
use crate::state::{DriverStatus, write_atomic};
use std::io::{Read, Write};

/// Writes the accept request for the next session, logs and notifies it. The request is one
/// line `nonce <32 lowercase hex>`, fresh each time: the root step echoes the nonce, and the
/// driver checks that the request it removes holds it. Refused (exit 1, nothing written) while
/// a session runs: `driver.json` shows a session and a driver holds the run lock. A request
/// given then would be withdrawn when that session ends. A `driver.json` that cannot be read
/// under the lock is refused too: whether a session runs cannot be told.
pub fn config(env: &Env, out: &mut dyn Write, err: &mut dyn Write) -> Result<(), String> {
    let build = &env.cfg.name;
    env.require_driver_user(&format!("accept config {build}"))?;
    if env.driver_running()? {
        match DriverStatus::read(env.paths) {
            Ok(Some(s)) if s.session.is_some() => {
                return Err(format!(
                    "a session of build {build} is running; a request given now would be \
                     withdrawn when it ends. Give `factoryctl accept config {build}` after it \
                     ends, or after `factoryctl stop session {build}`."
                ));
            }
            Ok(_) => {}
            Err(e) => {
                return Err(format!(
                    "a driver of build {build} is running, and whether a session runs cannot be \
                     told: {e}. Give `factoryctl accept config {build}` once the run has ended."
                ));
            }
        }
    }
    env.paths
        .ensure()
        .map_err(|e| format!("{}: {e}", env.paths.dir.display()))?;
    let file = env.paths.accept_config();
    let request = format!("nonce {}\n", nonce()?);
    write_atomic(&file, request.as_bytes()).map_err(|e| format!("{}: {e}", file.display()))?;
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

/// A fresh nonce: 16 bytes from `/dev/urandom`, as 32 lowercase hex characters.
fn nonce() -> Result<String, String> {
    const URANDOM: &str = "/dev/urandom";
    let mut bytes = [0u8; 16];
    std::fs::File::open(URANDOM)
        .and_then(|mut f| f.read_exact(&mut bytes))
        .map_err(|e| format!("reading {URANDOM} for the accept request's nonce: {e}"))?;
    Ok(bytes.iter().map(|b| format!("{b:02x}")).collect())
}

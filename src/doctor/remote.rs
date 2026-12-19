//! doctor's build-user side, reached over the session socket: the root step's answer (which
//! checks the template and the repositories against the baseline, ruling R2), then the build
//! user's own check lines.
//!
//! Never while an accept request is pending (decision 4): the root step would accept it on
//! doctor's connection, and the driver would not log it, so the first session would find it
//! spent and stop the build for the owner.

use super::report::Report;
use crate::config::BuildConfig;
use crate::session::{DOCTOR_REFUSED, SessionStarter};
use crate::state::{StatePaths, read_accept_request};

const NAME: &str = "session service";
/// The row for a decision the root step could not write to factoryctl's journal (0.3.0, #94).
pub const JOURNAL_ROW: &str = "journal entry";

/// The session service's rows: one `session service` line; when it answered, the build user's
/// lines as they came, indented, and one `build user's side` line.
pub fn driver_rows(
    cfg: &BuildConfig,
    paths: &StatePaths,
    starter: &dyn SessionStarter,
    r: &mut Report,
) {
    let b = &cfg.name;
    let request = paths.accept_config();
    match read_accept_request(&request) {
        Ok(None) => {}
        Ok(Some(_)) => {
            let shown = request.display();
            r.fail(
                NAME,
                &format!(
                    "an accept request is pending ({shown}): start the build to apply it at its \
                     first session, or remove the request with rm {shown} to withdraw it; doctor \
                     does not connect while one is pending, since its connection would spend it"
                ),
            );
            return;
        }
        Err(e) => {
            let shown = request.display();
            r.fail(
                NAME,
                &format!("{e}; look at {shown}, then remove it with rm {shown}"),
            );
            return;
        }
    }
    let (answer, unjournaled) = starter.doctor_noted(b);
    match answer {
        Ok((lines, code)) => {
            r.pass(
                NAME,
                "the root step answered ready (the template and the repositories match the \
                 baseline)",
            );
            // The root step's decision on this request is not in factoryctl's journal (0.3.0,
            // #94): its own line, before anything of the build user's, so trusted.
            if let Some(why) = unjournaled {
                r.warn(
                    JOURNAL_ROW,
                    &format!(
                        "the root step's decision on this doctor request was not written to \
                         factoryctl's journal: {why}; sudo factoryctl doctor {b} checks the rows \
                         {} and {}",
                        super::journal::SOCKET_ROW,
                        super::journal::SETTINGS_ROW
                    ),
                );
            }
            for line in &lines {
                r.indented(line);
            }
            if code == 0 {
                r.pass("build user's side", "");
            } else {
                r.fail(
                    "build user's side",
                    &format!("exit {code}; fix what the lines above name"),
                );
            }
        }
        Err(e) => match e.strip_prefix(DOCTOR_REFUSED) {
            Some(reason) => r.fail(
                NAME,
                &format!(
                    "the root step refused: {reason}; factoryctl accept config {b} after checking \
                     the change, or fix what it names"
                ),
            ),
            None => r.fail(NAME, &e),
        },
    }
}

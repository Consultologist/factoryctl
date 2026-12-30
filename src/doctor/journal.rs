//! The root half's rows for the journal namespace `factoryctl` (0.3.0, #94): its sockets are there
//! and root's alone, and its settings are those `init tool` writes, still the stricter of the
//! tool config's `[journal]` and the server's limits. Nothing is followed; every read is bounded.

use super::probe::{self, MAX_SYSTEM_FILE};
use super::report::Report;
use super::sys::Sys;
use crate::config::tool::{INIT_TOOL, TOOL_CONFIG, load_tool_owned, refusal};
use crate::init::journal::{
    DROP_IN_DIRS, JournalLimits, MAX_FILE_SEC, NAMESPACE_CONF, SERVICE_UNIT, SOCKET_DIR,
    SOCKET_UNIT, SOCKETS, VARLINK_SOCKET, VARLINK_UNIT, namespace_settings, read_server_limits,
    size_value, stricter, time_value,
};
use std::os::unix::fs::{FileTypeExt, MetadataExt};

pub const SOCKET_ROW: &str = "journal socket";
pub const SETTINGS_ROW: &str = "journal settings";

/// The namespace's sockets: each there, a socket, `sys.owner`'s, and no one else's to write to
/// (the package's drop-ins set `SocketMode=0600`); their folder root's and writable by no one
/// else. The varlink socket may be absent: it is made when the namespace's journald first starts
/// (#130).
pub fn socket_row(sys: &Sys, r: &mut Report) {
    let start = format!(
        "Run: sudo factoryctl init tool if its journal drop-in is missing, otherwise sudo \
         systemctl daemon-reload; then sudo systemctl enable --now {SOCKET_UNIT}"
    );
    let mut problems = Vec::new();
    match std::fs::symlink_metadata(sys.at(SOCKET_DIR)) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            return r.fail(
                SOCKET_ROW,
                &format!(
                    "{SOCKET_DIR} is not there: the journal namespace does not listen. {start}"
                ),
            );
        }
        Err(e) => {
            return r.fail(
                SOCKET_ROW,
                &format!("{SOCKET_DIR} cannot be read ({e}), so this check could not be made."),
            );
        }
        Ok(m) if !m.is_dir() => problems.push(format!(
            "{SOCKET_DIR} is not a folder (a link is never followed). {start}"
        )),
        Ok(m) if m.uid() != sys.owner || m.mode() & 0o022 != 0 => problems.push(format!(
            "{SOCKET_DIR} is not root's alone (user id {}, mode {:04o}): another user could put \
             a socket of their own there. {start}",
            m.uid(),
            m.mode() & 0o7777
        )),
        Ok(_) => {}
    }
    if problems.is_empty() {
        for name in SOCKETS.into_iter().chain([VARLINK_SOCKET]) {
            let p = format!("{SOCKET_DIR}/{name}");
            match std::fs::symlink_metadata(sys.at(&p)) {
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                    if name != VARLINK_SOCKET {
                        problems.push(format!("{p} is not there. {start}"));
                    }
                }
                Err(e) => problems.push(format!("{p} cannot be read ({e}).")),
                Ok(m) if !m.file_type().is_socket() => {
                    problems.push(format!("{p} is not a socket. {start}"));
                }
                Ok(m) if m.uid() != sys.owner => problems.push(format!(
                    "{p} is owned by user id {}, not root's: it is not the namespace's own. \
                     {start}",
                    m.uid()
                )),
                Ok(m) if m.mode() & 0o077 != 0 => {
                    let (who, unit) = if name == VARLINK_SOCKET {
                        ("use factoryctl's journal's control socket", VARLINK_UNIT)
                    } else {
                        ("write to factoryctl's journal", SOCKET_UNIT)
                    };
                    problems.push(format!(
                        "{p} is mode {:04o}: others than root can {who}. The package's drop-in \
                         sets SocketMode=0600: reinstall factoryctl, then sudo systemctl \
                         daemon-reload and sudo systemctl restart {unit}",
                        m.mode() & 0o7777
                    ));
                }
                Ok(_) => {}
            }
        }
    }
    if problems.is_empty() {
        r.pass(SOCKET_ROW, "root's alone");
    }
    for p in problems {
        r.fail(SOCKET_ROW, &p);
    }
}

fn limit_lines(l: &JournalLimits) -> [(&'static str, Option<u64>); 4] {
    [
        ("SystemMaxUse", l.max_use),
        ("MaxRetentionSec", l.retention_secs),
        ("SystemKeepFree", l.keep_free),
        ("SystemMaxFiles", l.max_files),
    ]
}

/// The value as the namespace's file writes it, for a message.
fn shown_value(key: &str, v: Option<u64>) -> String {
    match (key, v) {
        (_, None) => "none".into(),
        ("MaxRetentionSec", Some(n)) => time_value(n),
        ("SystemMaxFiles", Some(n)) => n.to_string(),
        (_, Some(n)) => size_value(n),
    }
}

/// The namespace's settings: there, root's, kept on disk with a new file each day, every limit
/// the stricter pair gives present (a failure when one is missing), and each still the stricter
/// of the tool's and the server's (a warning when not). A drop-in folder of the namespace fails:
/// factoryctl writes none, and one could change any of these.
pub fn settings_row(sys: &Sys, r: &mut Report) {
    let again = format!("Run {INIT_TOOL} again");
    let mut problems = Vec::new();
    for d in DROP_IN_DIRS {
        match std::fs::symlink_metadata(sys.at(d)) {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => problems.push(format!("{d} cannot be read ({e}).")),
            Ok(_) => problems.push(format!(
                "{d} exists: a drop-in there could change the journal's settings, and factoryctl \
                 writes none. Move it out, then run sudo systemctl restart {SERVICE_UNIT}"
            )),
        }
    }
    let text = match probe::read_root_file(sys, NAMESPACE_CONF, MAX_SYSTEM_FILE) {
        Ok(Some(t)) => Some(t),
        Ok(None) => {
            problems.push(format!(
                "{NAMESPACE_CONF} is missing: the journal has none of factoryctl's settings. \
                 Run {INIT_TOOL}"
            ));
            None
        }
        Err(e) => {
            problems.push(e);
            None
        }
    };
    let installed = match text.as_deref().map(namespace_settings) {
        Some(Ok(s)) => Some(s),
        Some(Err(e)) => {
            problems.push(format!("{NAMESPACE_CONF}: {e}. {again}"));
            None
        }
        None => None,
    };
    let Some(installed) = installed else {
        for p in problems {
            r.fail(SETTINGS_ROW, &p);
        }
        return;
    };
    if installed.storage.as_deref() != Some("persistent") {
        problems.push(format!(
            "{NAMESPACE_CONF} does not keep the journal on disk (Storage=persistent). {again}"
        ));
    }
    if installed.max_file_sec != Some(MAX_FILE_SEC) {
        problems.push(format!(
            "{NAMESPACE_CONF} does not start a new file each day (MaxFileSec=1day), so an age \
             limit is not kept to the day. {again}"
        ));
    }
    let tool = match load_tool_owned(&sys.at(TOOL_CONFIG), sys.owner) {
        Ok(t) => Some(t),
        Err(e) => {
            problems.push(format!("its limits cannot be compared: {}", refusal(&e)));
            None
        }
    };
    let server = match read_server_limits(sys.runner, sys.root, sys.owner) {
        Ok(s) => Some(s),
        Err(e) => {
            problems.push(format!(
                "its limits cannot be compared with the server's: {e}. Correct it, then run \
                 {INIT_TOOL} again"
            ));
            None
        }
    };
    let mut warnings = Vec::new();
    if let (Some(tool), Some(server)) = (tool, server) {
        let want = stricter(&tool.journal, &server);
        for ((key, has), (_, wants)) in limit_lines(&installed.limits)
            .into_iter()
            .zip(limit_lines(&want))
        {
            match (has, wants) {
                (None, Some(_)) => problems.push(format!(
                    "{NAMESPACE_CONF} has no {key}, so the journal lacks that limit. {again}"
                )),
                (has, wants) if has != wants => warnings.push(format!(
                    "{key}={} is no longer the stricter of {TOOL_CONFIG}'s and the server's \
                     ({}): run {INIT_TOOL} again, then sudo systemctl restart {SERVICE_UNIT}",
                    shown_value(key, has),
                    shown_value(key, wants)
                )),
                _ => {}
            }
        }
    }
    if problems.is_empty() && warnings.is_empty() {
        r.pass(SETTINGS_ROW, "kept on disk, the stricter limits");
    }
    for p in problems {
        r.fail(SETTINGS_ROW, &p);
    }
    for w in warnings {
        r.warn(SETTINGS_ROW, &w);
    }
}

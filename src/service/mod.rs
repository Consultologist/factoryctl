//! The session service: what systemd runs for each connection to a build's session socket.
//! Shared here: the build named by the service (`FACTORYCTL_BUILD`), and the control lines.

#![deny(clippy::indexing_slicing)]

pub mod above;
pub mod exit_line;
pub mod home;
pub mod journal;
pub mod org_policy;
pub mod repos;
pub mod root_step;
pub mod wrapper;

use std::ffi::OsStr;
use std::os::fd::BorrowedFd;

pub use crate::session::MAX_CONTROL_LINE;

/// What a cut control line ends with, in place of what did not fit.
const CUT: &str = "…";

/// The build named by the service's `FACTORYCTL_BUILD`: set, and UTF-8. (Whether it is a valid
/// build name is `load_build`'s check.)
pub fn build_from_env(value: Option<&OsStr>) -> Result<String, String> {
    match value {
        None => Err("FACTORYCTL_BUILD is not set in the session service's environment".into()),
        Some(v) => v
            .to_str()
            .map(str::to_string)
            .ok_or_else(|| "FACTORYCTL_BUILD is not UTF-8".to_string()),
    }
}

/// The user id of the process at the other end of `fd`, the connection systemd accepted
/// (`SO_PEERCRED`): the user that connected, as the kernel recorded it at `connect`. Read once,
/// first, before any byte of the connection is read (0.2.0, Task 16). An error, or a descriptor
/// that is not a Unix socket, is an `Err`: the connection is then refused.
///
/// Seen in the session unit with all its settings, in the root step (`ExecStartPre=+`) and in the
/// wrapper alike (systemd 259.9, Ubuntu 26.04, 2026-12-02): the connecting user's id in both,
/// root's included.
pub fn peer_uid_of(fd: BorrowedFd<'_>) -> Result<u32, String> {
    use nix::sys::socket::{
        AddressFamily, SockaddrLike, SockaddrStorage, getsockname, getsockopt,
        sockopt::PeerCredentials,
    };
    use std::os::fd::AsRawFd;
    let local = getsockname::<SockaddrStorage>(fd.as_raw_fd())
        .map_err(|e| format!("the connection is not a socket ({e})"))?;
    if local.family() != Some(AddressFamily::Unix) {
        return Err("the connection is not a Unix socket".to_string());
    }
    getsockopt(&fd, PeerCredentials)
        .map(|c| c.uid())
        .map_err(|e| format!("cannot read who connected (SO_PEERCRED): {e}"))
}

/// Who may use a build's session socket at all (0.2.0, Task 16): the build's own driver user
/// (`driver_uid`), or root (`sudo factoryctl doctor`). The socket is `root:factoryctl-drivers`
/// `0660`, so every build's driver user can open every build's socket: this is what keeps one
/// build's driver from another's session. Checked by the root step before it acts on anything,
/// and by the wrapper before it reads a byte.
pub fn peer_allowed(peer_uid: u32, driver_uid: u32) -> Result<(), String> {
    if peer_uid == driver_uid || peer_uid == 0 {
        Ok(())
    } else {
        Err(format!(
            "the connection is from user id {peer_uid}: only this build's driver user (user id \
             {driver_uid}) or root may use its session socket"
        ))
    }
}

/// `factoryctl: <head><body>\n`, at most [`MAX_CONTROL_LINE`] bytes. `head` is the line's fixed
/// words (`ready`, `refused `, `accepted <nonce> `) and is written as it is; `body` is escaped
/// ([`escape_into`]) and, when the line would be too long, cut between two characters or
/// escapes and ended with `…`, so the result is one valid UTF-8 line whatever `body` holds.
pub fn control_line(head: &str, body: &[u8]) -> String {
    line_with(&format!("factoryctl: {head}"), body)
}

/// `<head><body>\n`, `body` escaped and cut as [`control_line`] says: for an output line held to
/// the same limit.
pub(crate) fn line_with(head: &str, body: &[u8]) -> String {
    let mut line = head.to_string();
    let room = MAX_CONTROL_LINE.saturating_sub(line.len() + 1);
    let mut escaped = String::new();
    if !escape_into(&mut escaped, body, room) {
        // Cut again, leaving room for the mark.
        escaped.clear();
        escape_into(&mut escaped, body, room.saturating_sub(CUT.len()));
        escaped.push_str(CUT);
    }
    line.push_str(&escaped);
    line.push('\n');
    line
}

/// `s` with every control character escaped as [`escape_into`] does, except the tab, which is
/// kept: for text shown on a terminal one line at a time (doctor's report), where a line break
/// is the caller's to split on first. Never cut.
pub fn escape_text(s: &str) -> String {
    let mut out = String::new();
    for (i, part) in s.split('\t').enumerate() {
        if i > 0 {
            out.push('\t');
        }
        escape_into(&mut out, part.as_bytes(), usize::MAX);
    }
    out
}

/// `s` with every control character escaped as [`escape_text`] escapes it (the tab kept), but
/// the backslash left as it is: for text already escaped once (a child doctor's lines, the session
/// service's control lines), or whose backslashes are its own (a printed shell command, a systemd
/// unit's name), so it reads as it was written and no raw control byte gets through. Raw text from
/// outside (a path, GitHub's or a helper's words) is escaped with [`escape_text`] or [`shown`]
/// instead, so that a name holding the four characters `\x0a` never reads as an escaped line
/// break.
pub fn escape_controls(s: &str) -> String {
    let mut out = String::new();
    for c in s.chars() {
        if c == '\t' || !(c < ' ' || c == '\x7f' || is_unicode_control(c)) {
            out.push(c);
        } else if (c as u32) < 0x80 {
            out.push_str(&format!("\\x{:02x}", c as u32));
        } else {
            out.push_str(&format!("\\u{{{:04x}}}", c as u32));
        }
    }
    out
}

/// Text from outside (GitHub's message, a path, an address) as it may be shown: escaped as
/// [`escape_into`] escapes it, at most 300 bytes, `…` when cut.
pub fn shown(text: &str) -> String {
    let mut out = String::new();
    if !escape_into(&mut out, text.as_bytes(), 300) {
        out.push('…');
    }
    out
}

/// Appends `bytes` to `out`, escaping as `\xNN` every byte below 0x20, 0x7f, the backslash and
/// every byte that is not part of valid UTF-8, and as `\u{XXXX}` every other control, format,
/// line or paragraph separator character (they reach the owner's terminal and notifications), so
/// the text holds no line break or other control character and reads back unambiguously. Stops
/// before the first character or escape that would take `out` past `limit` bytes, and then
/// returns `false`.
pub fn escape_into(out: &mut String, bytes: &[u8], limit: usize) -> bool {
    let push = |out: &mut String, piece: &str| {
        if out.len() + piece.len() > limit {
            return false;
        }
        out.push_str(piece);
        true
    };
    for chunk in bytes.utf8_chunks() {
        for c in chunk.valid().chars() {
            let ok = if c < ' ' || c == '\x7f' || c == '\\' {
                push(out, &format!("\\x{:02x}", c as u32))
            } else if is_unicode_control(c) {
                push(out, &format!("\\u{{{:04x}}}", c as u32))
            } else {
                push(out, c.encode_utf8(&mut [0; 4]))
            };
            if !ok {
                return false;
            }
        }
        for b in chunk.invalid() {
            if !push(out, &format!("\\x{b:02x}")) {
                return false;
            }
        }
    }
    true
}

/// A character of general category Cc (the C1 controls, U+0080 to U+009F; the others are
/// escaped as bytes), Cf (format: soft hyphen, bidi marks, overrides and isolates, zero-width
/// characters, tags, …), Zl or Zp (U+2028, U+2029), as of Unicode 15.1.
fn is_unicode_control(c: char) -> bool {
    matches!(
        c,
        '\u{80}'..='\u{9f}'
            | '\u{ad}'
            | '\u{600}'..='\u{605}'
            | '\u{61c}'
            | '\u{6dd}'
            | '\u{70f}'
            | '\u{890}'..='\u{891}'
            | '\u{8e2}'
            | '\u{180e}'
            | '\u{200b}'..='\u{200f}'
            | '\u{2028}'..='\u{202e}'
            | '\u{2060}'..='\u{2064}'
            | '\u{2066}'..='\u{206f}'
            | '\u{feff}'
            | '\u{fff9}'..='\u{fffb}'
            | '\u{110bd}'
            | '\u{110cd}'
            | '\u{13430}'..='\u{1343f}'
            | '\u{1bca0}'..='\u{1bca3}'
            | '\u{1d173}'..='\u{1d17a}'
            | '\u{e0001}'
            | '\u{e0020}'..='\u{e007f}'
    )
}

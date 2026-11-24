//! The session service: what systemd runs for each connection to a build's session socket.
//! Shared here: the build named by the service (`FACTORYCTL_BUILD`), and the control lines.

pub mod above;
pub mod exit_line;
pub mod root_step;
pub mod wrapper;

use std::ffi::OsStr;

/// The most bytes a control line holds, its `\n` included (docs/04, the reply).
pub const MAX_CONTROL_LINE: usize = 4096;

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

/// `factoryctl: <head><body>\n`, at most [`MAX_CONTROL_LINE`] bytes. `head` is the line's fixed
/// words (`ready`, `refused `, `accepted <nonce> `) and is written as it is; `body` is escaped
/// ([`escape_into`]) and, when the line would be too long, cut between two characters or
/// escapes and ended with `…`, so the result is one valid UTF-8 line whatever `body` holds.
pub fn control_line(head: &str, body: &[u8]) -> String {
    let mut line = format!("factoryctl: {head}");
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

/// Appends `bytes` to `out`, escaping as `\xNN` every byte below 0x20, 0x7f, the backslash and
/// every byte that is not part of valid UTF-8, and as `\u{XXXX}` the C1 controls and the bidi
/// overrides and isolates (they reach the owner's terminal and notifications), so the text holds
/// no line break or other control character and reads back unambiguously. Stops before the first character or escape that
/// would take `out` past `limit` bytes, and then returns `false`.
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

/// A C1 control (U+0080 to U+009F), or a bidi override or isolate (U+202A to U+202E, U+2066 to
/// U+2069).
fn is_unicode_control(c: char) -> bool {
    matches!(c, '\u{80}'..='\u{9f}' | '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
}

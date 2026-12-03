//! The session's receipt for unread rulings (0.2.0, Task 14; docs/06, "Rulings").
//!
//! One line of its own in a new comment on the area's issue:
//!
//! ```text
//! factoryctl receipt: area <area> head <40 lowercase hex, or none> rulings <id>,<id>
//! ```
//!
//! Matched exactly: the comment is split on `\n`, one trailing `\r` is dropped from each line,
//! nothing else is trimmed. A receipt cannot prove that a ruling was understood or followed; it
//! catches honest failures (a crash, a limit, a lost login), not a session set on cheating
//! (decision 9).

use crate::github::comments::Comment;
use crate::state::after::Snapshot;

/// A receipt line, read.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Receipt {
    pub area: String,
    /// The area branch's head, or `None` for `none`.
    pub head: Option<String>,
    pub rulings: Vec<u64>,
}

/// `line` as a receipt, if it is exactly one: the words single-spaced, the head 40 lowercase hex
/// digits or `none`, the ids decimal without leading zeros, comma-separated, no spaces.
pub fn parse_receipt(line: &str) -> Option<Receipt> {
    let words: Vec<&str> = line.split(' ').collect();
    let [
        "factoryctl",
        "receipt:",
        "area",
        area,
        "head",
        head,
        "rulings",
        ids,
    ] = words.as_slice()
    else {
        return None;
    };
    if area.is_empty() {
        return None;
    }
    let head = match *head {
        "none" => None,
        h if h.len() == 40 && h.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')) => {
            Some(h.to_string())
        }
        _ => return None,
    };
    let rulings = ids
        .split(',')
        .map(|id| {
            let ok =
                !id.is_empty() && id.bytes().all(|b| b.is_ascii_digit()) && !id.starts_with('0');
            if ok { id.parse::<u64>().ok() } else { None }
        })
        .collect::<Option<Vec<u64>>>()?;
    Some(Receipt {
        area: area.to_string(),
        head,
        rulings,
    })
}

/// The receipt in a comment's text: the first line that is one.
fn receipt_in(body: &str) -> Option<Receipt> {
    body.split('\n')
        .map(|l| l.strip_suffix('\r').unwrap_or(l))
        .find_map(parse_receipt)
}

/// Whether the comments `now` on the area's issue hold a valid receipt for the session whose
/// look before it gave `snapshot`. The receipt counted is the newest (highest id) comment that
/// the session's `account` posted after the snapshot (its id not in it) and that holds a receipt
/// line; it alone counts. It is valid when it names `area`, the branch's `head` now (`None`: the
/// branch does not exist), and every ruling unread in the snapshot (more ids are allowed).
pub fn receipt_ok(
    snapshot: &Snapshot,
    now: &[Comment],
    account: &str,
    area: &str,
    head: Option<&str>,
) -> bool {
    let newest = now
        .iter()
        .filter(|c| {
            c.author
                .as_ref()
                .is_some_and(|a| a.login.eq_ignore_ascii_case(account))
        })
        .filter(|c| !snapshot.all_ids.contains(&c.id))
        .filter_map(|c| receipt_in(&c.body).map(|r| (c.id, r)))
        .max_by_key(|(id, _)| *id);
    let Some((_, receipt)) = newest else {
        return false;
    };
    receipt.area == area
        && receipt.head.as_deref() == head
        && snapshot
            .unread()
            .iter()
            .all(|id| receipt.rulings.contains(id))
}

//! The session's receipt for unread rulings (0.2.0, Task 14; docs/06, "Rulings") and for the plan the
//! owner approved (0.3.0, #63).
//!
//! One line of its own in a new comment on the area's issue:
//!
//! ```text
//! factoryctl receipt: area <area> head <40 lowercase hex, or none> rulings <id>,<id>
//! factoryctl receipt: area <area> head <head> rulings <ids, or none> plan <64 lowercase hex>
//! ```
//!
//! The second form is a session's that was given an approved plan, the first any other's. Matched
//! exactly: the comment is split on `\n`, one trailing `\r` is dropped from each line,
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
    /// Empty for `none`, which only the form with a plan has.
    pub rulings: Vec<u64>,
    /// The approved plan's SHA-256, in the form that names one.
    pub plan: Option<String>,
}

/// `line` as a receipt, if it is exactly one: the words single-spaced, the head 40 lowercase hex
/// digits or `none`, the ids decimal without leading zeros, comma-separated, no spaces; with a plan,
/// its 64 lowercase hex digits, and the ids may be `none`.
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
        rest @ ..,
    ] = words.as_slice()
    else {
        return None;
    };
    let hex = |s: &str, len: usize| {
        s.len() == len && s.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
    };
    let plan = match rest {
        [] => None,
        ["plan", sha256] if hex(sha256, 64) => Some(sha256.to_string()),
        _ => return None,
    };
    if area.is_empty() {
        return None;
    }
    let head = match *head {
        "none" => None,
        h if hex(h, 40) => Some(h.to_string()),
        _ => return None,
    };
    let rulings = if plan.is_some() && *ids == "none" {
        Vec::new()
    } else {
        ids.split(',')
            .map(|id| {
                let ok = !id.is_empty()
                    && id.bytes().all(|b| b.is_ascii_digit())
                    && !id.starts_with('0');
                if ok { id.parse::<u64>().ok() } else { None }
            })
            .collect::<Option<Vec<u64>>>()?
    };
    Some(Receipt {
        area: area.to_string(),
        head,
        rulings,
        plan,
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
/// line of either form; it alone counts. It is valid when it names `area`, the branch's `head` now
/// (`None`: the branch does not exist), every ruling unread in the snapshot (more ids are allowed),
/// and `plan`, the SHA-256 of the approved plan the session was given (`None`: it was given none, and
/// the receipt names none).
pub fn receipt_ok(
    snapshot: &Snapshot,
    now: &[Comment],
    account: &str,
    area: &str,
    head: Option<&str>,
    plan: Option<&str>,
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
        && receipt.plan.as_deref() == plan
        && snapshot
            .unread()
            .iter()
            .all(|id| receipt.rulings.contains(id))
}

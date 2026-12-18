//! What the session service's side said, as the owner is shown it (0.3.0, #72): the build user's
//! side wrote it, and something a session left behind could have, so it is only ever quoted.

use crate::service::escape_controls;

/// How many characters of the service's words an event, a notice or a stop's detail holds.
const SHOWN: usize = 200;

/// What stands where a login or a token was.
const REMOVED: &str = "[removed]";

/// How a GitHub or Claude token begins.
const TOKENS: [&str; 7] = [
    "ghp_",
    "gho_",
    "ghu_",
    "ghs_",
    "ghr_",
    "github_pat_",
    "sk-ant-",
];

/// `text` for an event, a notice or a stop's detail: marked as unverified, on one line, without
/// the logins and tokens in it, and cut to [`SHOWN`] characters.
pub(super) fn said(text: &str) -> String {
    let text = without_secrets(&one_line(text));
    let shown = if text.chars().count() > SHOWN {
        let cut: String = text.chars().take(SHOWN - 1).collect();
        format!("{cut}…")
    } else {
        text
    };
    marked(&shown)
}

/// The whole of `text`, marked and on one line: for a session's log and the driver's own output.
pub(super) fn said_in_full(text: &str) -> String {
    marked(&one_line(text))
}

fn marked(text: &str) -> String {
    format!("the service said: {text} (unverified)")
}

fn one_line(text: &str) -> String {
    escape_controls(text).replace('\t', " ")
}

/// `text` with each word's login (`user:password@`, or anything before the `@` of an address with
/// a scheme), an address's query and fragment, and any known token replaced.
fn without_secrets(text: &str) -> String {
    let separates = |c: char| c.is_whitespace() || matches!(c, '\'' | '"' | '<' | '>');
    text.split_inclusive(separates)
        .map(|piece| {
            let word = piece.trim_end_matches(separates);
            let end = piece.strip_prefix(word).unwrap_or_default();
            format!("{}{end}", clean_word(word))
        })
        .collect()
}

fn clean_word(word: &str) -> String {
    // The last `@`: a password may hold one itself.
    let word = match word.rsplit_once('@') {
        Some((login, host)) => match login.split_once("://") {
            Some((scheme, _)) => format!("{scheme}://{REMOVED}@{host}"),
            None if login.contains(':') => format!("{REMOVED}@{host}"),
            None => word.to_string(),
        },
        None => word.to_string(),
    };
    let word = match word.split_once("://") {
        Some((scheme, rest)) => match rest.find(['?', '#']).and_then(|at| rest.get(..=at)) {
            Some(kept) => format!("{scheme}://{kept}{REMOVED}"),
            None => word,
        },
        None => word,
    };
    TOKENS
        .iter()
        .fold(word, |w, start| without_token(&w, start))
}

/// `word` with every run of token characters that begins with `start` replaced.
fn without_token(word: &str, start: &str) -> String {
    let mut parts = word.split(start);
    let mut out = parts.next().unwrap_or_default().to_string();
    for part in parts {
        out.push_str(REMOVED);
        out.push_str(
            part.trim_start_matches(|c: char| c.is_ascii_alphanumeric() || matches!(c, '_' | '-')),
        );
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn logins_and_tokens_are_removed() {
        let rows = [
            ("no route to host", "no route to host"),
            (
                "'https://bot:pw@example.com/x.git': 403",
                "'https://[removed]@example.com/x.git': 403",
            ),
            (
                "https://tok@example.com/x",
                "https://[removed]@example.com/x",
            ),
            (
                "https://u:p@w/d@example.com/x",
                "https://[removed]@example.com/x",
            ),
            (
                "proxy bot:pw@example.com failed",
                "proxy [removed]@example.com failed",
            ),
            (
                "https://example.com/x?token=a b",
                "https://example.com/x?[removed] b",
            ),
            (
                "https://example.com/x#t=a",
                "https://example.com/x#[removed]",
            ),
            (
                "https://example.com/ghp_aB1/x",
                "https://example.com/[removed]/x",
            ),
            ("bad github_pat_a_B1, twice", "bad [removed], twice"),
            // An SSH address holds no secret.
            ("git@alias:owner/repo.git", "git@alias:owner/repo.git"),
        ];
        for (text, want) in rows {
            assert_eq!(without_secrets(text), want, "{text}");
        }
    }

    /// Removed before the cut, so that no cut leaves half a login that is not seen as one.
    #[test]
    fn cut_after_the_removal() {
        let text = format!(
            "{} https://bot:{}@example.com/",
            "a".repeat(180),
            "p".repeat(50)
        );
        let got = said(&text);
        // The message names what was left, never the text itself: a failing run must not print
        // what looks like a login.
        assert!(!got.contains("pp"), "part of the password was left");
        assert!(!got.contains("bot"), "the login was left");
        assert_eq!(said("é\n\tb"), "the service said: é\\x0a b (unverified)");
        let exact = "é".repeat(SHOWN);
        assert_eq!(said(&exact), marked(&exact));
        assert_eq!(
            said(&format!("{exact}é")),
            marked(&format!("{}…", "é".repeat(SHOWN - 1)))
        );
    }
}

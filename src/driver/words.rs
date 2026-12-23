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
/// a scheme), an address's query and fragment, the value of a `NAME=value` whose name is a
/// secret's, the credential after `Authorization:`, and any known token replaced.
fn without_secrets(text: &str) -> String {
    let separates = |c: char| c.is_whitespace() || matches!(c, '\'' | '"' | '<' | '>');
    let mut next = Next::Clean;
    text.split_inclusive(separates)
        .map(|piece| {
            let word = piece.trim_end_matches(separates);
            let end = piece.strip_prefix(word).unwrap_or_default();
            // Separators side by side leave empty words: what is awaited is still to come.
            if word.is_empty() {
                return end.to_string();
            }
            let (shown, after) = match next {
                Next::Secret => (REMOVED.to_string(), Next::Clean),
                Next::Credential if is_scheme(word) => (word.to_string(), Next::Secret),
                Next::Credential => (REMOVED.to_string(), Next::Clean),
                Next::Clean => (clean_word(word), after_clean(word, end)),
            };
            next = after;
            format!("{shown}{end}")
        })
        .collect()
}

/// What [`without_secrets`] does with the next word that is not empty.
#[derive(Clone, Copy)]
enum Next {
    /// Cleans it on its own.
    Clean,
    /// Follows `Authorization:`: the scheme, which is kept, or else the credential.
    Credential,
    /// Replaces it.
    Secret,
}

/// What `word`, ended by `end`, says about the word after it.
fn after_clean(word: &str, end: &str) -> Next {
    let quoted = end.starts_with(['\'', '"', '<']);
    if word.eq_ignore_ascii_case("authorization:") {
        Next::Credential
    } else if quoted && word.strip_suffix('=').is_some_and(names_a_secret) {
        Next::Secret
    } else {
        Next::Clean
    }
}

fn is_scheme(word: &str) -> bool {
    ["bearer", "token", "basic"]
        .iter()
        .any(|scheme| word.eq_ignore_ascii_case(scheme))
}

/// Whether `name`, of a `NAME=value`, is a secret's: its last part (split on `_`, `-`, `.` and
/// camel case) says so, or the whole of it is `auth`.
fn names_a_secret(name: &str) -> bool {
    let name = name.trim_start_matches('-');
    let part = name.rsplit(['_', '-', '.']).next().unwrap_or_default();
    name.eq_ignore_ascii_case("auth")
        || matches!(
            last_camel_word(part).to_ascii_lowercase().as_str(),
            "token"
                | "secret"
                | "password"
                | "passwd"
                | "pwd"
                | "key"
                | "apikey"
                | "credential"
                | "credentials"
        )
}

/// The last word of a camel-case `part`: `Token` of `accessToken`, `Key` of `APIKey`.
fn last_camel_word(part: &str) -> &str {
    let mut start = 0;
    let mut before: Option<char> = None;
    let mut chars = part.char_indices().peekable();
    while let Some((at, c)) = chars.next() {
        let after_lower = before.is_some_and(|b| b.is_lowercase() || b.is_ascii_digit());
        let ends_capitals = before.is_some_and(char::is_uppercase)
            && chars.peek().is_some_and(|(_, n)| n.is_lowercase());
        if c.is_uppercase() && (after_lower || ends_capitals) {
            start = at;
        }
        before = Some(c);
    }
    part.get(start..).unwrap_or_default()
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
    let word = match word.split_once('=') {
        Some((name, value)) if !value.is_empty() && names_a_secret(name) => {
            format!("{name}={REMOVED}")
        }
        _ => word,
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

    #[test]
    fn keys_and_authorization_are_removed() {
        let cleaned = [
            ("GH_TOKEN=abc failed", "GH_TOKEN=[removed] failed"),
            ("token=abc", "token=[removed]"),
            ("api_key=abc", "api_key=[removed]"),
            ("PASSWORD=p", "PASSWORD=[removed]"),
            ("client_secret=s", "client_secret=[removed]"),
            ("accessToken=abc", "accessToken=[removed]"),
            ("APIKey=abc", "APIKey=[removed]"),
            ("--password=p", "--password=[removed]"),
            ("auth=abc", "auth=[removed]"),
            ("GH_TOKEN=\"abc\"", "GH_TOKEN=\"[removed]\""),
            ("token='abc'", "token='[removed]'"),
            ("token=<abc>", "token=<[removed]>"),
            ("token=abc@host", "token=[removed]"),
            (
                "Authorization: Bearer abc",
                "Authorization: Bearer [removed]",
            ),
            (
                "authorization: token abc x",
                "authorization: token [removed] x",
            ),
            (
                "Authorization:  Basic  abc",
                "Authorization:  Basic  [removed]",
            ),
            ("AUTHORIZATION: abc", "AUTHORIZATION: [removed]"),
            (
                "Authorization: \"Bearer abc\"",
                "Authorization: \"Bearer [removed]\"",
            ),
            (
                "-H 'Authorization: token abc'",
                "-H 'Authorization: token [removed]'",
            ),
        ];
        let kept = [
            "Authorization:",
            "Authorization: Bearer",
            "token=",
            "token= unset",
            "path=/a/b",
            "x=1",
            "a=b c=d",
            "--depth=1",
            "StrictHostKeyChecking=no",
            "author=me",
            "monkey=1",
            "token_type=bearer",
        ];
        for (text, want) in cleaned {
            assert_eq!(without_secrets(text), want, "{text}");
        }
        for text in kept {
            assert_eq!(without_secrets(text), text, "{text}");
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

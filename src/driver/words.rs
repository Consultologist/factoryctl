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
    // Removed before the escaping, which would glue a line's first word to the one before it.
    let text = one_line(&without_secrets(text));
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
/// a scheme), an address's query and fragment, the value of every `NAME=value` whose name is a
/// secret's, the credential after `Authorization:`, and any known token replaced. Whitespace,
/// control characters, quotes and angle brackets end a word.
fn without_secrets(text: &str) -> String {
    let separates =
        |c: char| c.is_whitespace() || c.is_control() || matches!(c, '\'' | '"' | '<' | '>');
    let mut out = String::new();
    let mut next = Next::Clean;
    for piece in text.split_inclusive(separates) {
        let word = piece.trim_end_matches(separates);
        let end = piece.strip_prefix(word).unwrap_or_default();
        next = match next {
            // Inside a secret's quotes nothing is shown until the quote that closes them.
            Next::Quoted { closer, hidden } => {
                if end.starts_with(closer) && !word.ends_with('\\') {
                    if hidden || !word.is_empty() {
                        out.push_str(REMOVED);
                    }
                    out.push_str(end);
                    Next::Clean
                } else {
                    Next::Quoted {
                        closer,
                        hidden: true,
                    }
                }
            }
            // Separators side by side leave empty words: what is awaited is still to come, or
            // this is the quote that opens it.
            awaited if word.is_empty() => {
                out.push_str(end);
                match (awaited, closer_of(end)) {
                    (Next::Secret, Some(closer)) => Next::Quoted {
                        closer,
                        hidden: false,
                    },
                    _ => awaited,
                }
            }
            awaited => {
                let (cleaned, after) = clean(word, end);
                let (shown, after) = match awaited {
                    Next::Credential if is_scheme(word) => (word, Next::Secret),
                    // Replaced, and still read for what it says about the next one.
                    Next::Secret | Next::Credential => (REMOVED, after),
                    _ => (cleaned.as_str(), after),
                };
                out.push_str(shown);
                out.push_str(end);
                after
            }
        };
    }
    // Quotes that are never closed.
    if matches!(next, Next::Quoted { hidden: true, .. }) {
        out.push_str(REMOVED);
    }
    out
}

/// What [`without_secrets`] does with what comes next.
#[derive(Clone, Copy)]
enum Next {
    /// Cleans the word on its own.
    Clean,
    /// Follows `Authorization:`: the scheme, which is kept, or else the credential.
    Credential,
    /// Replaces the word, or all that the quotes it opens with hold.
    Secret,
    /// Inside a secret's quotes: `hidden` once something there is left out.
    Quoted { closer: char, hidden: bool },
}

/// `word`, ended by `end`, cleaned, and what it says about what comes next.
fn clean(word: &str, end: &str) -> (String, Next) {
    let cleaned = clean_word(word);
    let header = "authorization:";
    // ASCII lowercase keeps every byte's place.
    if let Some(at) = cleaned.to_ascii_lowercase().rfind(header) {
        let (head, rest) = cleaned
            .split_at_checked(at + header.len())
            .unwrap_or_default();
        if rest.is_empty() {
            return (cleaned, Next::Credential);
        }
        if is_scheme(rest) {
            return (cleaned, Next::Secret);
        }
        return (format!("{head}{REMOVED}"), Next::Clean);
    }
    let empty_secret = word
        .strip_suffix('=')
        .is_some_and(|before| names_a_secret(name_before(before)));
    let next = match closer_of(end) {
        _ if !empty_secret => Next::Clean,
        Some(closer) => Next::Quoted {
            closer,
            hidden: false,
        },
        // A control character, as a colour code begins with, may stand before the value.
        None if end.starts_with(char::is_control) => Next::Secret,
        None => Next::Clean,
    };
    (cleaned, next)
}

/// The character that closes what `end` opens, if it opens anything.
fn closer_of(end: &str) -> Option<char> {
    match end.chars().next() {
        Some(quote @ ('\'' | '"')) => Some(quote),
        Some('<') => Some('>'),
        _ => None,
    }
}

fn is_scheme(word: &str) -> bool {
    ["bearer", "token", "basic"]
        .iter()
        .any(|scheme| word.eq_ignore_ascii_case(scheme))
}

/// The name at the end of `text`, which is what stands before a `=`.
fn name_before(text: &str) -> &str {
    text.rsplit(['=', '&', ',', ';', ':', '(', '{', '['])
        .next()
        .unwrap_or_default()
        .trim_start_matches(|c: char| !c.is_alphanumeric())
}

/// How much of `value`, what follows a `NAME=`, belongs to it: all of it, or up to the `&`, `,`
/// or `;` that another `NAME=` follows. A password may hold those characters itself.
fn value_length(value: &str) -> usize {
    let in_name = |c: char| c.is_alphanumeric() || matches!(c, '_' | '-' | '.');
    value
        .match_indices(['&', ',', ';'])
        .find(|&(at, _)| {
            let after = value.get(at + 1..).unwrap_or_default();
            let rest = after.trim_start_matches(in_name);
            rest.len() < after.len() && rest.starts_with('=')
        })
        .map_or(value.len(), |(at, _)| at)
}

/// `word` with the value of every `NAME=value` in it whose name is a secret's replaced (see
/// [`value_length`] for where a value ends).
fn without_values(word: &str) -> String {
    let mut out = String::new();
    let mut done = 0;
    for (at, _) in word.match_indices('=') {
        let (before, value) = (word.get(..at), word.get(at + 1..));
        let (Some(before), Some(value)) = (before, value) else {
            continue;
        };
        let length = value_length(value);
        // A `=` inside a value already replaced names nothing.
        if at < done || length == 0 || !names_a_secret(name_before(before)) {
            continue;
        }
        out.push_str(word.get(done..=at).unwrap_or_default());
        out.push_str(REMOVED);
        done = at + 1 + length;
    }
    out.push_str(word.get(done..).unwrap_or_default());
    out
}

/// Whether `name`, of a `NAME=value`, is a secret's: its last part (split on `_`, `-`, `.` and
/// camel case) says so, or the whole of it is `auth`.
fn names_a_secret(name: &str) -> bool {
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
    let word = without_values(&word);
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
            ("password=\"a b\"", "password=\"[removed]\""),
            ("password='a b' x", "password='[removed]' x"),
            ("token=\"Bearer abc\"", "token=\"[removed]\""),
            ("token=\"a \\\"b c\" d", "token=\"[removed]\" d"),
            ("token=\"a b", "token=\"[removed]"),
            ("A_TOKEN=\"\" x", "A_TOKEN=\"\" x"),
            (
                "A_TOKEN=\"\" PASSWORD=\"x\"",
                "A_TOKEN=\"\" PASSWORD=\"[removed]\"",
            ),
            (
                "Authorization: Bearer \"abc def\"",
                "Authorization: Bearer \"[removed]\"",
            ),
            ("--env=GH_TOKEN=abc", "--env=GH_TOKEN=[removed]"),
            ("a=b&token=abc", "a=b&token=[removed]"),
            ("user=me,password=abc", "user=me,password=[removed]"),
            ("token=abc;x=1", "token=[removed];x=1"),
            ("token=abc&x=1", "token=[removed]&x=1"),
            ("token=abc&key=def", "token=[removed]&key=[removed]"),
            ("password=ab,cd", "password=[removed]"),
            ("password=a;b", "password=[removed]"),
            ("password=a&=b", "password=[removed]"),
            ("token=a,b&x=1", "token=[removed]&x=1"),
            ("token=a&password=b", "token=[removed]&password=[removed]"),
            ("(token=abc", "(token=[removed]"),
            (",password=p", ",password=[removed]"),
            ("env:TOKEN=abc", "env:TOKEN=[removed]"),
            (
                "-H 'Authorization:Bearer abc'",
                "-H 'Authorization:Bearer [removed]'",
            ),
            ("Authorization:abc", "Authorization:[removed]"),
            (
                "Proxy-Authorization: Basic abc",
                "Proxy-Authorization: Basic [removed]",
            ),
            (
                "http.extraheader=Authorization: basic abc",
                "http.extraheader=Authorization: basic [removed]",
            ),
            (
                "token='' Authorization: Bearer abc",
                "token='' Authorization: Bearer [removed]",
            ),
            (
                "Authorization: Authorization: Bearer abc",
                "Authorization: [removed] Bearer [removed]",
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

    /// Through `said`, which escapes control characters only after the removal.
    #[test]
    fn nothing_is_left_behind_a_control_character_or_a_quote() {
        let texts = [
            "fatal\nAuthorization: Bearer abc",
            "a=1\nGH_TOKEN=abc",
            "x\rtoken=abc",
            "x\x1bAuthorization: Bearer abc",
            "token=\x1b[31mabc",
            "token=\n\"abc\"",
            "token=\"x\nabc\"",
            "token=\"Bearer abc\"",
            "Authorization: \"Bearer abc\"",
            "-H 'Authorization:Bearer abc'",
            "Proxy-Authorization: Basic abc",
            "http.extraheader=Authorization: basic abc",
            "token='' Authorization: Bearer abc",
        ];
        for text in texts {
            let got = said(text);
            assert!(!got.contains("abc"), "{got}");
            assert!(got.contains(REMOVED), "{got}");
        }
        assert_eq!(said("a\nb\tc"), "the service said: a\\x0ab c (unverified)");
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

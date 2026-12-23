//! What the session service's side said, as the owner is shown it (0.3.0, #72): the build user's
//! side wrote it, and something a session left behind could have, so it is only ever quoted.

use std::ops::Range;

use crate::service::escape_controls;

/// How many characters of the service's words an event, a notice or a stop's detail holds.
const SHOWN: usize = 200;

/// What stands where a login or a token was.
const REMOVED: &str = "[removed]";

/// What stands, while the words are read, where a terminal escape sequence was: a character no
/// text should hold, read as part of a name and removed from everything else.
const BREAK: char = '\u{FDD0}';

/// `text` without the [`BREAK`]s in it.
fn unmarked(text: &str) -> String {
    text.replace(BREAK, "")
}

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
    let text = without_escapes(text);
    for piece in text.split_inclusive(separates) {
        let marked = piece.trim_end_matches(separates);
        let end = piece.strip_prefix(marked).unwrap_or_default();
        // Only a name is read with the breaks in it.
        let word = unmarked(marked);
        let word = word.as_str();
        next = match next {
            Next::Quoted(quote) => inside_quotes(&mut out, quote, word, marked, end),
            // Separators side by side leave empty words, and a `\` may escape a quote: what is
            // awaited is still to come, or this is the quote that opens it.
            awaited if word.is_empty() => {
                out.push_str(end);
                opened(awaited, end, false)
            }
            awaited @ (Next::Credential | Next::Secret) if word == "\\" => {
                out.push_str(word);
                out.push_str(end);
                opened(awaited, end, true)
            }
            awaited => {
                let (cleaned, after) = clean(marked, end);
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
    if matches!(next, Next::Quoted(Quote { hidden: true, .. })) {
        out.push_str(REMOVED);
    }
    out
}

/// What [`without_secrets`] does with what comes next: the state it is in between two words.
///
/// - [`Next::Clean`] is where it starts. Into it: a word that names no secret still to come; a
///   secret's word replaced; the quotes of a secret closed with nothing awaited. Out of it: [`clean`] reads a word
///   that ends in `authorization:` (to [`Next::Credential`], or [`Next::Quoted`] when a quote
///   follows at once), `authorization: <scheme>` (to [`Next::Secret`]), or a secret's `NAME=`
///   with no value (to [`Next::Secret`] past a control character, or [`Next::Quoted`] when a
///   quote or `<` follows).
/// - [`Next::Credential`]: after `Authorization:`, awaiting its scheme or credential. Out of it:
///   a scheme, kept (to [`Next::Secret`]); any other word, replaced (to what that word says, as
///   from [`Next::Clean`]); a quote or `\` and a quote (to [`Next::Quoted`], with `scheme` set).
///   Empty words keep it.
/// - [`Next::Secret`]: awaiting a secret's value. Out of it: the word, replaced (to what it says,
///   as from [`Next::Clean`]); a quote or `\` and a quote (to [`Next::Quoted`]). Empty words
///   keep it.
/// - [`Next::Quoted`]: inside a secret's quotes; see [`Quote`]. Out of it, at the closing quote:
///   a scheme alone inside (to [`Next::Secret`]); else, with what was inside replaced, to what
///   the quotes' `wait` says follows them (quotes that held nothing while awaiting a credential
///   reopen at the closing quote, still awaiting it): [`Next::Clean`] when nothing is awaited, else
///   [`Next::Credential`], [`Next::Secret`], or [`Next::Quoted`] opened at the closing quote.
///   Text that ends with the quotes still open has [`REMOVED`] added if anything inside was
///   left out.
#[derive(Clone, Copy)]
enum Next {
    /// Cleans the word on its own.
    Clean,
    /// Follows `Authorization:`: the scheme, which is kept, or else the credential.
    Credential,
    /// Replaces the word, or all that the quotes it opens with hold.
    Secret,
    /// Inside a secret's quotes.
    Quoted(Quote),
}

/// The quotes around a secret, while they are open ([`Next::Quoted`]).
///
/// Opened by [`opened`] with `hidden` unset, and `scheme` set when a credential is awaited. In
/// [`inside_quotes`], each word: closes them when it ends at `closer` (after a `\` exactly when
/// `escaped`); if `scheme` is set and the word is a scheme, it is kept and `scheme` unset (still
/// open, or [`Next::Secret`] if this closes them); an empty word while `scheme` is set keeps its
/// space; any other empty word keeps its space while nothing is hidden; any other word is left
/// out, setting `hidden` and unsetting `scheme`.
///
/// The quote that opened them may only have closed ordinary quotes (`"q=Authorization:"
/// token="abc"`). `wait` follows that other reading, word by word as [`without_secrets`] would:
/// it starts with what was awaited, and when the quotes close it says what follows them, its own
/// quotes opening at the closing quote itself.
#[derive(Clone, Copy)]
struct Quote {
    closer: char,
    /// Opened by `\"` or `\'`, and so closed by the same.
    escaped: bool,
    /// Something inside is left out.
    hidden: bool,
    /// A credential's scheme may still come first, and is kept.
    scheme: bool,
    /// What is awaited, were the quote that opened these one that closed ordinary quotes.
    wait: Wait,
}

/// What is awaited in the other reading of a secret's quotes ([`Quote`]'s `wait`).
#[derive(Clone, Copy)]
enum Wait {
    Nothing,
    Credential,
    Secret,
    /// Inside the quotes of a secret's value, closed by `closer` (after a `\` when `escaped`);
    /// `scheme` as in [`Quote`].
    Quoted {
        closer: char,
        escaped: bool,
        scheme: bool,
    },
}

impl Wait {
    /// The wait that `next`, read from a word, stands for.
    fn of(next: Next) -> Wait {
        match next {
            Next::Clean => Wait::Nothing,
            Next::Credential => Wait::Credential,
            Next::Secret => Wait::Secret,
            Next::Quoted(quote) => Wait::Quoted {
                closer: quote.closer,
                escaped: quote.escaped,
                scheme: quote.scheme,
            },
        }
    }

    /// The wait after `word`, ended by `end`, read as [`without_secrets`] reads it outside a
    /// secret's quotes: `marked` is the word with its [`BREAK`]s, as [`clean`] reads it.
    fn after(self, word: &str, marked: &str, end: &str) -> Wait {
        match self {
            Wait::Quoted {
                closer,
                escaped,
                scheme,
            } => {
                if !(end.starts_with(closer) && word.ends_with('\\') == escaped) {
                    // A scheme, or any other word, ends the wait for a scheme.
                    return Wait::Quoted {
                        closer,
                        escaped,
                        scheme: scheme && word.is_empty(),
                    };
                }
                let content = if escaped {
                    word.strip_suffix('\\').unwrap_or(word)
                } else {
                    word
                };
                match content {
                    // `"Bearer" abc` and `"" "Bearer abc"`, as in [`inside_quotes`].
                    _ if scheme && is_scheme(content) => Wait::Secret,
                    "" if scheme => Wait::Credential,
                    _ => Wait::of(clean(marked, end).1),
                }
            }
            Wait::Credential | Wait::Secret if word.is_empty() || word == "\\" => {
                match closer_of(end) {
                    Some(closer) => Wait::Quoted {
                        closer,
                        escaped: word == "\\",
                        scheme: matches!(self, Wait::Credential),
                    },
                    None => self,
                }
            }
            Wait::Credential if is_scheme(word) => Wait::Secret,
            _ => Wait::of(clean(marked, end).1),
        }
    }

    /// What follows quotes closed while this was awaited.
    fn next(self) -> Next {
        match self {
            Wait::Nothing => Next::Clean,
            Wait::Credential => Next::Credential,
            Wait::Secret => Next::Secret,
            Wait::Quoted {
                closer,
                escaped,
                scheme,
            } => Next::Quoted(Quote {
                closer,
                escaped,
                hidden: false,
                scheme,
                wait: if scheme {
                    Wait::Credential
                } else {
                    Wait::Secret
                },
            }),
        }
    }
}

/// What follows `awaited` when `end` is met before the awaited word: the inside of the quotes it
/// opens, or the same wait.
fn opened(awaited: Next, end: &str, escaped: bool) -> Next {
    match (awaited, closer_of(end)) {
        (Next::Credential | Next::Secret, Some(closer)) => Next::Quoted(Quote {
            closer,
            escaped,
            hidden: false,
            scheme: matches!(awaited, Next::Credential),
            // Were this quote a closing one, what was awaited is still to come.
            wait: Wait::of(awaited),
        }),
        _ => awaited,
    }
}

/// Takes one word, ended by `end`, inside a secret's quotes: nothing of it is shown but a
/// scheme that comes first and the quote that closes them. `marked` is the word with its
/// [`BREAK`]s.
fn inside_quotes(out: &mut String, mut quote: Quote, word: &str, marked: &str, end: &str) -> Next {
    let closes = end.starts_with(quote.closer) && word.ends_with('\\') == quote.escaped;
    let content = match word.strip_suffix('\\') {
        Some(content) if closes => content,
        _ => word,
    };
    let backslash = if closes && quote.escaped { "\\" } else { "" };
    if quote.scheme && is_scheme(content) {
        out.push_str(content);
        out.push_str(backslash);
        out.push_str(end);
        quote.scheme = false;
        quote.wait = quote.wait.after(word, marked, end);
        // `"Bearer" abc`: the credential follows the quotes.
        return if closes {
            Next::Secret
        } else {
            Next::Quoted(quote)
        };
    }
    if closes {
        let nothing = !quote.hidden && content.is_empty();
        if !nothing {
            out.push_str(REMOVED);
        }
        out.push_str(backslash);
        out.push_str(end);
        // `"q=Authorization:" token="abc"`, `"x&token=" "abc"`: were these quotes ordinary ones
        // closed by the word that opened them, what that reading awaits is still to come, and
        // the closing quote may open it. So do quotes that held nothing, not even a scheme
        // (`'Authorization:' 'Bearer abc'`, `"Authorization:" "Digest abc"`).
        return quote.wait.after(word, marked, end).next();
    }
    quote.wait = quote.wait.after(word, marked, end);
    if word.is_empty() {
        // A space before the scheme, or before anything is left out, is kept.
        if !quote.hidden {
            out.push_str(end);
        }
    } else {
        quote.hidden = true;
        quote.scheme = false;
    }
    Next::Quoted(quote)
}

/// `text` with each of its whole terminal escape sequences (colours, titles, links), which would
/// otherwise split a secret from its name, replaced by a [`BREAK`]. An unfinished one is left as
/// it is.
fn without_escapes(text: &str) -> String {
    let mut out = String::new();
    let mut rest = text;
    while let Some(at) = rest.find('\x1b') {
        let (before, from) = rest.split_at_checked(at).unwrap_or((rest, ""));
        out.push_str(before);
        rest = match escape_length(from).and_then(|length| from.get(length..)) {
            Some(after) => {
                out.push(BREAK);
                after
            }
            None => {
                out.push('\x1b');
                from.get(1..).unwrap_or_default()
            }
        };
    }
    out.push_str(rest);
    out
}

/// The length in bytes of the CSI or OSC sequence `text` begins with, if it is a whole one.
fn escape_length(text: &str) -> Option<usize> {
    if let Some(body) = text.strip_prefix("\x1b[") {
        // Parameters and intermediates, then one final byte.
        let at = body.find(|c: char| !(' '..='?').contains(&c))?;
        let last = body.get(at..)?.chars().next()?;
        ('@'..='~').contains(&last).then_some(2 + at + 1)
    } else {
        let body = text.strip_prefix("\x1b]")?;
        // Ended by BEL, or by ESC `\`.
        let at = body.find(['\x07', '\x1b'])?;
        let ending = body.get(at..)?;
        let length = if ending.starts_with('\x07') {
            1
        } else {
            ending.starts_with("\x1b\\").then_some(2)?
        };
        Some(2 + at + length)
    }
}

/// `word`, ended by `end`, cleaned and without its [`BREAK`]s, and what it says about what comes
/// next.
fn clean(word: &str, end: &str) -> (String, Next) {
    let mut cleaned = clean_word(word);
    let header = "authorization:";
    // ASCII lowercase keeps every byte's place.
    let lower = cleaned.to_ascii_lowercase();
    if let (Some(first), Some(last)) = (lower.find(header), lower.rfind(header)) {
        let (head, rest) = cleaned
            .split_at_checked(first + header.len())
            .unwrap_or_default();
        // The next word follows the last header; all after the first is one secret, unless it is
        // nothing but a scheme.
        let next = after_header(cleaned.get(last + header.len()..).unwrap_or_default(), end);
        if !(matches!(rest, "" | "\\") || is_scheme(rest)) {
            cleaned = format!("{head}{REMOVED}");
        }
        // A header that awaits nothing leaves a secret's `NAME=` at the word's end still to read.
        if !matches!(next, Next::Clean) {
            return (cleaned, next);
        }
    } else {
        // `https://h/p?q=1,Authorization:`: the header was inside what was replaced, and the
        // credential still follows it.
        let plain = unmarked(word);
        if let Some(last) = plain.to_ascii_lowercase().rfind(header) {
            let next = after_header(plain.get(last + header.len()..).unwrap_or_default(), end);
            if !matches!(next, Next::Clean) {
                return (cleaned, next);
            }
        }
    }
    // `NAME=` or `NAME=\`, the value still to come.
    // Breaks after the last `=` are no part of a value.
    let (escaped, empty_secret) = match word.rsplit_once('=') {
        Some((before, value)) => {
            let value = unmarked(value);
            let empty = matches!(value.as_str(), "" | "\\");
            (value == "\\", empty && names_a_secret(name_before(before)))
        }
        None => (false, false),
    };
    let next = match closer_of(end) {
        _ if !empty_secret => Next::Clean,
        Some(_) => opened(Next::Secret, end, escaped),
        // A control character may stand before the value.
        None if end.starts_with(char::is_control) => Next::Secret,
        None => Next::Clean,
    };
    (cleaned, next)
}

/// What follows a word whose last `Authorization:` header is followed by `tail`, the word ended
/// by `end`.
fn after_header(tail: &str, end: &str) -> Next {
    if tail.is_empty() {
        opened(Next::Credential, end, false)
    } else if tail == "\\" {
        // `Authorization:\"Bearer abc\"`: the `\` escapes the quote that opens the credential.
        opened(Next::Credential, end, true)
    } else if is_scheme(tail) {
        Next::Secret
    } else {
        Next::Clean
    }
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

/// Whether `c` may be part of a name.
fn in_name(c: char) -> bool {
    c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '.' | BREAK)
}

/// The name at the end of `text`, which is what stands before a `=`, without a leading `-`.
fn name_before(text: &str) -> &str {
    let start = text.trim_end_matches(in_name).len();
    text.get(start..)
        .unwrap_or_default()
        .trim_start_matches('-')
}

/// How much of `value`, what follows a `NAME=`, belongs to it: all of it, or up to the `&`, `,`
/// or `;` that another `NAME=` follows. A password may hold those characters itself.
fn value_length(value: &str) -> usize {
    value
        .match_indices(['&', ',', ';'])
        .find(|&(at, _)| {
            let after = value.get(at + 1..).unwrap_or_default();
            let rest = after.trim_start_matches(in_name);
            rest.len() < after.len() && rest.starts_with('=')
        })
        .map_or(value.len(), |(at, _)| at)
}

/// Where in `word` the value of each `NAME=value` whose name is a secret's stands (see
/// [`value_length`] for where a value ends).
fn value_spans(word: &str) -> Vec<Range<usize>> {
    let mut spans = Vec::new();
    let mut done = 0;
    for (at, _) in word.match_indices('=') {
        let (before, value) = (word.get(..at), word.get(at + 1..));
        let (Some(before), Some(value)) = (before, value) else {
            continue;
        };
        let length = value_length(value);
        // A `=` inside a value already replaced names nothing, and a lone `\` is no value.
        let empty = value
            .get(..length)
            .is_some_and(|value| matches!(unmarked(value).as_str(), "" | "\\"));
        if at < done || empty || !names_a_secret(name_before(before)) {
            continue;
        }
        done = at + 1 + length;
        spans.push(at + 1..done);
    }
    spans
}

/// Where in `word`, read without its breaks, an address's login (`user:password@`, or anything
/// before the `@` of an address with a scheme; the last `@`, as a password may hold one itself)
/// and its query and fragment stand.
fn address_spans(word: &str) -> Vec<Range<usize>> {
    let mut spans = Vec::new();
    let mut scheme_end = word.find("://").map(|at| at + 3);
    let mut from = 0;
    if let Some(at) = word.rfind('@') {
        let login = word.get(..at).unwrap_or_default();
        match login.find("://") {
            Some(scheme) => {
                spans.push(scheme + 3..at);
                // `bot:pw@h,token=https://x@y`: a login before the scheme, of another address.
                let before = login.get(..scheme).unwrap_or_default();
                if let Some(other) = before.rfind('@')
                    && before.get(..other).is_some_and(|login| login.contains(':'))
                {
                    spans.push(0..other);
                }
            }
            None if login.contains(':') => {
                spans.push(0..at);
                // `bot:pw@h,https://h/?q`: the address with a scheme follows the login.
                scheme_end = word
                    .get(at..)
                    .and_then(|rest| rest.find("://"))
                    .map(|found| at + found + 3);
            }
            None => {}
        }
        if !spans.is_empty() {
            from = at;
        }
    }
    if let Some(start) = scheme_end.map(|end| end.max(from))
        && let Some(mark) = word.get(start..).and_then(|rest| rest.find(['?', '#']))
    {
        spans.push(start + mark + 1..word.len());
    }
    spans
}

/// For each byte of `marked` and for its end, where it falls in `marked` without its [`BREAK`]s.
fn plain_offsets(marked: &str) -> Vec<usize> {
    let mut offsets = Vec::with_capacity(marked.len() + 1);
    let mut plain = 0;
    for c in marked.chars() {
        offsets.extend(std::iter::repeat_n(plain, c.len_utf8()));
        if c != BREAK {
            plain += c.len_utf8();
        }
    }
    offsets.push(plain);
    offsets
}

/// `text` with each of `spans`, joined where they meet or overlap, replaced by [`REMOVED`].
fn replaced(text: &str, mut spans: Vec<Range<usize>>) -> String {
    spans.sort_by_key(|span| (span.start, span.end));
    let mut out = String::new();
    let mut done = 0;
    let mut spans = spans.into_iter().peekable();
    while let Some(mut span) = spans.next() {
        while let Some(next) = spans.next_if(|next| next.start <= span.end) {
            span.end = span.end.max(next.end);
        }
        out.push_str(text.get(done..span.start).unwrap_or_default());
        out.push_str(REMOVED);
        done = span.end;
    }
    out.push_str(text.get(done..).unwrap_or_default());
    out
}

/// Whether `name`, of a `NAME=value`, is a secret's: read with the terminal escape sequences that
/// stood in it removed, and read from just after each of them, as if it began a word.
fn names_a_secret(name: &str) -> bool {
    std::iter::once(unmarked(name))
        .chain(
            name.match_indices(BREAK)
                .map(|(at, _)| unmarked(name.get(at + BREAK.len_utf8()..).unwrap_or_default())),
        )
        .any(|name| is_secret_name(name.trim_start_matches('-')))
}

/// Whether `name` is a secret's: its last part (split on `_`, `-`, `.` and camel case, without the
/// digits that end it, and past any parts of digits alone) says so, or the whole of it is `auth`.
fn is_secret_name(name: &str) -> bool {
    // `GH_TOKEN_2`: a part of digits alone says nothing, and the one before it is read.
    let part = name
        .rsplit(['_', '-', '.'])
        .find(|part| part.is_empty() || !part.bytes().all(|b| b.is_ascii_digit()))
        .unwrap_or_default();
    let part = part.trim_end_matches(|c: char| c.is_ascii_digit());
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

/// `marked` without its [`BREAK`]s, and with all that either reading removes replaced: an
/// address's login, query and fragment, read without the breaks, and each secret's value, read
/// with them (a name may stand behind one). Neither reading hides what the other needs.
fn clean_word(marked: &str) -> String {
    let plain = unmarked(marked);
    let offsets = plain_offsets(marked);
    let at = |i: usize| offsets.get(i).copied().unwrap_or(plain.len());
    let mut spans = address_spans(&plain);
    spans.extend(
        value_spans(marked)
            .into_iter()
            .map(|span| at(span.start)..at(span.end)),
    );
    let word = replaced(&plain, spans);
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
            // Empty quotes may close ordinary ones and open the value's own.
            ("A_TOKEN=\"\" x", "A_TOKEN=\"\" [removed]"),
            (
                "A_TOKEN=\"\" PASSWORD=\"x\"",
                "A_TOKEN=\"\" [removed]\"[removed]\"",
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
            ("token='' Authorization: Bearer abc", "token='' [removed]"),
            (
                "Authorization: Authorization: Bearer abc",
                "Authorization: [removed] Bearer [removed]",
            ),
            ("/cb?token=abc", "/cb?token=[removed]"),
            ("#token=abc", "#token=[removed]"),
            ("|password=p", "|password=[removed]"),
            (
                "https://h/x?token=\"abc\"",
                "https://h/x?[removed]\"[removed]\"",
            ),
            ("Authorization: \"abc def\"", "Authorization: \"[removed]\""),
            (
                "Authorization: \"Bearer abc def\"",
                "Authorization: \"Bearer [removed]\"",
            ),
            (
                "Authorization:\"Bearer abc def\"",
                "Authorization:\"Bearer [removed]\"",
            ),
            (
                "Authorization:abc,Authorization:def",
                "Authorization:[removed]",
            ),
            (
                "Authorization:abc,Authorization:Bearer def",
                "Authorization:[removed] [removed]",
            ),
            (
                "Authorization:Bearer,Authorization: def",
                "Authorization:[removed] [removed]",
            ),
            (r#"token=\"abc\""#, r#"token=\"[removed]\""#),
            (r#"token=\'a b\' x"#, r#"token=\'[removed]\' x"#),
            (r#"token=\"a b\""#, r#"token=\"[removed]\""#),
            (r#"token=\"\" x"#, r#"token=\"\" [removed]"#),
            (r#"token=\"a b"#, r#"token=\"[removed]"#),
            (
                r#"Authorization: \"Bearer abc\""#,
                r#"Authorization: \"Bearer [removed]\""#,
            ),
            (
                r#"Authorization: Bearer \"abc def\""#,
                r#"Authorization: Bearer \"[removed]\""#,
            ),
            // Quotes that close on nothing leave the credential still to come.
            (
                "'Authorization:' 'Bearer abc'",
                "'Authorization:' 'Bearer [removed]'",
            ),
            (
                "\"Authorization: \" \"abc\"",
                "\"Authorization: \" \"[removed]\"",
            ),
            (
                r#"Authorization:\"Bearer abc\""#,
                r#"Authorization:\"Bearer [removed]\""#,
            ),
            (
                r#"-H \"Authorization: Bearer abc\""#,
                r#"-H \"Authorization: Bearer [removed]""#,
            ),
            ("GH_TOKEN2=abc", "GH_TOKEN2=[removed]"),
            ("key1=x", "key1=[removed]"),
            ("password01=p", "password01=[removed]"),
            ("GH_TOKEN_2=abc", "GH_TOKEN_2=[removed]"),
            ("token-2=abc", "token-2=[removed]"),
        ];
        let kept = [
            "Authorization:",
            "Authorization: Bearer",
            "token=",
            "token= unset",
            r"token=\ unset",
            "path=/a/b",
            "x=1",
            "a=b c=d",
            "--depth=1",
            "StrictHostKeyChecking=no",
            "author=me",
            "monkey=1",
            "token_type=bearer",
            "x2=1",
            "x_2=1",
            "v-2=1",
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
            "\x1b[31mtoken=abc\x1b[0m",
            "token=\x1b[1mabc\x1b[0m",
            "Authorization: \x1b[1mBearer abc\x1b[0m",
            "\x1b]0;title\x07token=abc",
            "tok\x1b]8;;x\x1b\\en=abc",
            "https://h/x?token=\"abc\"",
            "x\x1b[0mtoken=abc",
            "my\x1b[1mtoken=abc",
            "token=\x1b[0m\\\"abc\\\"",
            "token=\x1b[0m\\'abc\\'",
            "token=\x1b[32m\\\"abc def\\\"",
            "'Authorization:' 'Bearer abc'",
            "\"Authorization: \" \"abc\"",
            r#"Authorization:\"Bearer abc\""#,
            r#"-H \"Authorization: Bearer abc\""#,
            // A name glued to an address across an escape sequence.
            "bot:pw@h,x\x1b[0mtoken=abc",
            "my\x1b[0mtoken=abc,https://u:p@h",
            "a\x1b[0mpassword=abc,https://h/?q",
            "my\x1b[0mtoken=abc,url=https://h/p?q=1",
            // A header inside an address's query: its credential is still the next word.
            "https://h/p?q=1,Authorization: Bearer abc",
            // A value's rule must not hide the `@` or `?` an address's rule needs.
            "https://bot:abc&token=x@h",
            "bot:abc,key=x@h",
            "https://abc:password=x@h",
            "https://h/key=a?x=1&sig=abc",
            // A header that awaits nothing leaves a `NAME=` at the word's end to be read.
            "https://h/p?h=Authorization:x&token=\"abc\"",
            // Two addresses in one word: each login is hidden.
            "bot:abc@h,token=https://x@y",
        ];
        for text in texts {
            let got = said(text);
            assert!(!got.contains("abc") && !got.contains("def"), "{got}");
            assert!(got.contains(REMOVED), "{got}");
        }
        assert_eq!(said("a\nb\tc"), "the service said: a\\x0ab c (unverified)");
        for (text, want) in [
            ("bot:pw@h,x\x1b[0mtoken=abc", "[removed]@h,xtoken=[removed]"),
            ("my\x1b[0mtoken=abc,https://u:p@h", "mytoken=[removed]"),
            ("a\x1b[0mpassword=abc,https://h/?q", "apassword=[removed]"),
            (
                "my\x1b[0mtoken=abc,url=https://h/p?q=1",
                "mytoken=[removed],url=https://h/p?[removed]",
            ),
            // A login and a value that overlap are hidden as one: here the host goes with them,
            // which hides more, never less.
            ("https://u:password=abc@h", "https://[removed]"),
        ] {
            assert_eq!(said(text), marked(want), "{text:?}");
        }
    }

    /// Every secret, behind every prefix and before every suffix: none is shown, and none panics.
    #[test]
    fn no_combination_shows_the_secret() {
        let secrets = [
            "token=abc",
            "GH_TOKEN=\"abc\"",
            "Authorization: Bearer abc",
            "bot:abc@h",
            "https://bot:abc@h",
            "https://bot:abc&token=x@h",
            "bot:abc,key=x@h",
            "https://abc:password=x@h",
            "https://h/key=a?x=1&sig=abc",
            "h=Authorization:x&token=\"abc\"",
            "bot:abc@h,token=https://x@y",
        ];
        let prefixes = [
            "",
            "x ",
            "x\n",
            "x\r",
            "\x1b[0m",
            "\x1b]0;t\x07",
            "\"",
            "'",
            "\\\"",
            ",",
            "&",
            "(",
            "https://h/p?q=1,",
        ];
        let suffixes = ["", " y", "\n", "\x1b[0m", "\"", "'", "\\\"", ",x=1", "&x=1"];
        let mut leaks = Vec::new();
        for secret in secrets {
            for prefix in prefixes {
                for suffix in suffixes {
                    let text = format!("{prefix}{secret}{suffix}");
                    let got = said(&text);
                    if got.contains("abc") {
                        leaks.push(format!("{text:?} -> {got:?}"));
                    }
                }
            }
        }
        assert!(leaks.is_empty(), "{}", leaks.join("\n"));
    }

    /// A quoted word that ends in a secret's `NAME=` or `Authorization:` closes ordinary quotes,
    /// which are read as opening the secret's: the value after them is hidden all the same.
    #[test]
    fn quotes_closed_on_a_name_or_a_header_leave_the_next_value_hidden() {
        assert_eq!(
            without_secrets(r#"git x "https://h/?q=Authorization:" token="abc""#),
            r#"git x "https://h/?[removed]" [removed]"[removed]""#
        );
        assert_eq!(
            without_secrets(r#"git x "Authorization:x&token=" password="abc""#),
            r#"git x "Authorization:[removed]" [removed]"[removed]""#
        );
        assert_eq!(
            without_secrets(r#""Authorization:" Bearer "abc""#),
            r#""Authorization:" Bearer "[removed]""#
        );
        assert_eq!(
            without_secrets(r#""https://h/?q=Authorization:" Bearer "abc""#),
            r#""https://h/?[removed]" Bearer "[removed]""#
        );
        for text in [
            r#"git x token="q=Authorization:" Bearer "abc""#,
            r#"git x token="q=Authorization:" "Bearer" abc"#,
            r#"x&token=Authorization:x&token=\'\'\"x&token='x\"abc"#,
            r#"password=password=\'\'x&token=Authorization:""\'abc&&"#,
            r#""Authorization:" "Digest abc""#,
            r#""Authorization:""Digest abc""#,
            "\"x&token=\" a\x1b[0mtoken=\"abc\"",
        ] {
            assert!(!without_secrets(text).contains("abc"), "{text}");
        }
        let firsts = [
            r#""https://h/?q=Authorization:""#,
            r#""Authorization:x&token=""#,
            r#""x&token=""#,
            r#""Authorization:""#,
            "'a,password='",
            r#"\"q=Authorization:\""#,
        ];
        let seconds = [
            r#" token="abc""#,
            " password='abc'",
            r#" "abc""#,
            r#" "Bearer abc""#,
            r#""abc""#,
            r#" Authorization: "abc""#,
            r#" key=\"abc\""#,
            r#" Authorization: Bearer "abc""#,
            r#" Authorization: token "abc""#,
            r#" password='x "abc y'"#,
            r#" Authorization: "Bearer" abc"#,
        ];
        let mut leaks = Vec::new();
        for first in firsts {
            for second in seconds {
                let text = format!("git x {first}{second} y");
                let got = said(&text);
                if got.contains("abc") {
                    leaks.push(format!("{text:?} -> {got:?}"));
                }
            }
        }
        assert!(leaks.is_empty(), "{}", leaks.join("\n"));
    }

    /// A colour code reads as nothing and as a word's start; neither is left in what is shown.
    #[test]
    fn escape_sequences_leave_no_mark() {
        assert_eq!(without_secrets("x\x1b[0mpath=/a"), "xpath=/a");
        assert_eq!(
            without_secrets("a\x1b[0mtok\x1b[1men=abc"),
            "atoken=[removed]"
        );
        assert_eq!(without_secrets("token=\x1b[0m x"), "token= x");
        assert_eq!(
            without_secrets("https:\x1b[0m//h/p?q=abc"),
            "https://h/p?[removed]"
        );
        assert_eq!(
            without_secrets("https:\x1b[0m//bot:abc@h"),
            "https://[removed]@h"
        );
        for text in [
            "\x1b",
            "\\",
            "\x1b[",
            "\x1b]0;",
            "token=\"\\",
            "Authorization:\\",
            "é\x1b[0mé=é",
            "\u{FDD0}=\u{FDD0}",
            "'\"<\\'\\\"",
        ] {
            assert!(!without_secrets(text).contains(BREAK), "{text:?}");
            said(text);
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

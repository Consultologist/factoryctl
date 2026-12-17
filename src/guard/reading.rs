//! A second reading of a shell command, for the guard's shell-text rules: the command without
//! what can stand between its words and hide them from a pattern. `git 2>/dev/null push`,
//! `git $(true) push` and `{git,push}` all run `git push`.
//!
//! The scan knows bash's quotes, expansions and redirections, not its grammar. It keeps its own
//! stack of what is open, so a deeply nested command cannot overflow the guard's.

/// `cmd` with three things changed outside quotes:
///
/// - a redirection, its target included, becomes a space. Of a here-document only the marker
///   goes; its body is read as if it were commands;
/// - a word that is only expansions (`$x`, `${…}`, `$(…)`, `$((…))`, backticks, also inside double
///   quotes) becomes a space, since it can expand to nothing. One that is part of a longer word
///   stays;
/// - a word that is a brace list becomes its parts with spaces between them, nested lists included.
///
/// Comments and process substitutions stay as written. From the first word whose quotes or
/// expansions do not balance, the rest of the text does too.
///
/// This loses text, so it may only ever add refusals to those of the command as written: gone are
/// the files that redirections name, the commands inside the expansions it removes, and what
/// follows a `<` or `>` that is a comparison (`[[ a > b ]]`, `((a > b))`). It also does not look
/// inside what it keeps: a redirection in `x=$(git 2>/dev/null push)` or `<(…)` is still there,
/// and an apostrophe in a here-document's body can leave all that follows as written.
pub fn simplified(cmd: &str) -> String {
    let mut out = String::with_capacity(cmd.len());
    let mut at = 0;
    while at < cmd.len() {
        match step(cmd, at, &mut out) {
            Some(next) => at = next,
            None => {
                out.push_str(cmd.get(at..).unwrap_or(cmd));
                break;
            }
        }
    }
    out
}

/// Reads one thing at `at`, which is not inside a word: writes its reading to `out` and returns
/// where it ends. `None`, with nothing written, when it does not balance.
fn step(cmd: &str, at: usize, out: &mut String) -> Option<usize> {
    let text = cmd.as_bytes();
    if let Some(end) = redirection(text, at)? {
        out.push(' ');
        return Some(end);
    }
    let after_gap = skip_blanks(text, at);
    if after_gap > at {
        // A line continuation joins lines, so it reads as a blank.
        let gap = cmd.get(at..after_gap)?;
        out.push_str(&gap.replace("\\\n", " "));
        return Some(after_gap);
    }
    if text.get(at) == Some(&b'#') {
        let end = comment_end(text, at);
        out.push_str(cmd.get(at..end)?);
        return Some(end);
    }
    let word = scan_word(text, at)?;
    if word.end == at {
        // A newline or an operator: `;`, `&`, `|`, `(` or `)`.
        out.push_str(cmd.get(at..at + 1)?);
        return Some(at + 1);
    }
    if let Some(parts) = brace_parts(&word, at) {
        for (start, end) in parts {
            out.push(' ');
            let part = cmd.get(start..end)?;
            if !scan_word(part.as_bytes(), 0)?.only_expansions() {
                out.push_str(part);
            }
        }
    } else if word.only_expansions() {
        out.push(' ');
    } else {
        out.push_str(cmd.get(at..word.end)?);
    }
    Some(word.end)
}

/// Where the redirection at `at` ends, its target included; `Some(None)` when there is none here,
/// and `None` when it does not balance. `at` must not be inside a word: a descriptor (`2>`,
/// `{fd}>`) is one only as a word of its own.
fn redirection(text: &[u8], at: usize) -> Option<Option<usize>> {
    let operator = match redirection_operator(text, descriptor_end(text, at)) {
        Some(end) => end,
        None => match (text.get(at), text.get(at + 1)) {
            (Some(b'&'), Some(b'>')) if text.get(at + 2) == Some(&b'>') => at + 3,
            (Some(b'&'), Some(b'>')) => at + 2,
            _ => return Some(None),
        },
    };
    let target = scan_word(text, skip_blanks(text, operator))?;
    Some(Some(target.end))
}

/// The end of a redirection operator that starts with `<` or `>`. `<(` and `>(` are process
/// substitutions, which are words.
fn redirection_operator(text: &[u8], at: usize) -> Option<usize> {
    let rest = text.get(at..)?;
    if rest.starts_with(b"<(") || rest.starts_with(b">(") {
        return None;
    }
    // Longest first.
    ["<<<", "<<-", "<<", "<&", "<>", "<", ">>", ">|", ">&", ">"]
        .iter()
        .find(|o| rest.starts_with(o.as_bytes()))
        .map(|o| at + o.len())
}

/// The end of the digits or the `{name}` at `at`; `at` itself when there are none.
fn descriptor_end(text: &[u8], at: usize) -> usize {
    if text.get(at) == Some(&b'{') {
        let end = name_end(text, at + 1);
        return if end > at + 1 && text.get(end) == Some(&b'}') {
            end + 1
        } else {
            at
        };
    }
    skip_while(text, at, |b| b.is_ascii_digit())
}

/// The end of the variable name at `at`; `at` itself when there is none.
fn name_end(text: &[u8], at: usize) -> usize {
    match text.get(at) {
        Some(b) if b.is_ascii_alphabetic() || *b == b'_' => {
            skip_while(text, at, |b| b.is_ascii_alphanumeric() || b == b'_')
        }
        _ => at,
    }
}

/// The first position from `at` whose byte is not `wanted`.
fn skip_while(text: &[u8], mut at: usize, wanted: impl Fn(u8) -> bool) -> usize {
    while text.get(at).is_some_and(|&b| wanted(b)) {
        at += 1;
    }
    at
}

/// The end of the spaces, tabs and line continuations at `at`.
fn skip_blanks(text: &[u8], mut at: usize) -> usize {
    loop {
        match (text.get(at), text.get(at + 1)) {
            (Some(b' ' | b'\t'), _) => at += 1,
            (Some(b'\\'), Some(b'\n')) => at += 2,
            _ => return at,
        }
    }
}

/// The end of the comment at `at`: its newline, or the end of the text.
fn comment_end(text: &[u8], at: usize) -> usize {
    skip_while(text, at, |b| b != b'\n')
}

/// A shell word, as far as the guard reads one.
#[derive(Debug, Default)]
struct Word {
    /// Where it ends: at a blank, a newline, an operator or the end of the text.
    end: usize,
    /// It holds an expansion.
    expansion: bool,
    /// It holds text that is not an expansion, quoted or not. Empty quotes are no text.
    literal: bool,
    /// Every `{`, `,` and `}` outside quotes and expansions, with its position.
    braces: Vec<(usize, u8)>,
}

impl Word {
    /// The word can expand to nothing, and then the command does not have it.
    fn only_expansions(&self) -> bool {
        self.expansion && !self.literal
    }
}

/// What is open at a point inside a word.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Open {
    /// `'…'`
    Single,
    /// `$'…'`, where a backslash escapes.
    Ansi,
    /// `"…"`
    Double,
    /// `$(…)`, `<(…)`, `>(…)`, and any parenthesis inside them.
    Paren,
    /// `${…}`
    Param,
    /// Backticks. As in bash, only an unescaped backtick ends them, quoted or not.
    Tick,
}

/// The word at `at`, empty when a blank or an operator is there; `None` when its quotes or
/// expansions do not balance.
fn scan_word(text: &[u8], at: usize) -> Option<Word> {
    let mut word = Word::default();
    // Innermost last.
    let mut open: Vec<Open> = Vec::new();
    let mut i = at;
    while let Some(&b) = text.get(i) {
        let next = text.get(i + 1).copied();
        let inside = open.last().copied();
        // Text of the word itself, not of an expansion in it. Quotes directly in the word are
        // never more than one deep.
        let own = match inside {
            None => true,
            Some(Open::Single | Open::Ansi | Open::Double) => open.len() == 1,
            Some(_) => false,
        };
        // How many bytes this takes, and whether they are text.
        let (taken, literal) = match (inside, b) {
            (Some(Open::Single), b'\'') | (Some(Open::Ansi), b'\'') => {
                open.pop();
                (1, false)
            }
            (Some(Open::Single), _) => (1, true),
            (_, b'\\') => (2, next != Some(b'\n')),
            (Some(Open::Ansi), _) => (1, true),
            (Some(Open::Tick), b'`') => {
                open.pop();
                (1, false)
            }
            (Some(Open::Tick), _) => (1, true),
            (_, b'`') => {
                word.expansion = true;
                open.push(Open::Tick);
                (1, false)
            }
            (_, b'$') => match dollar(text, i, inside == Some(Open::Double)) {
                Dollar::Text => (1, true),
                Dollar::Variable(end) => {
                    word.expansion = true;
                    (end - i, false)
                }
                Dollar::Opens(what) => {
                    word.expansion |= matches!(what, Open::Paren | Open::Param);
                    open.push(what);
                    (2, false)
                }
            },
            (Some(Open::Double), b'"') => {
                open.pop();
                (1, false)
            }
            (_, b'"') => {
                open.push(Open::Double);
                (1, false)
            }
            (Some(Open::Double), _) => (1, true),
            (_, b'\'') => {
                open.push(Open::Single);
                (1, false)
            }
            (Some(Open::Param), b'}') | (Some(Open::Paren), b')') => {
                open.pop();
                (1, false)
            }
            (Some(Open::Paren), b'(') => {
                open.push(Open::Paren);
                (1, false)
            }
            (Some(Open::Paren), b'#') if starts_word(text, i) => (comment_end(text, i) - i, false),
            (Some(_), _) => (1, true),
            (None, b'<' | b'>') if next == Some(b'(') => {
                open.push(Open::Paren);
                (2, true)
            }
            (None, b' ' | b'\t' | b'\n' | b';' | b'&' | b'|' | b'<' | b'>' | b'(' | b')') => break,
            (None, b'{' | b',' | b'}') => {
                word.braces.push((i, b));
                (1, true)
            }
            (None, _) => (1, true),
        };
        word.literal |= own && literal;
        i += taken;
    }
    word.end = i.min(text.len());
    open.is_empty().then_some(word)
}

/// The byte at `at`, inside `$(…)`, can start a word, so a `#` there starts a comment.
fn starts_word(text: &[u8], at: usize) -> bool {
    at.checked_sub(1)
        .and_then(|before| text.get(before))
        .is_some_and(|b| b" \t\n;&|()".contains(b))
}

/// What a `$` starts.
enum Dollar {
    /// Nothing: it is itself.
    Text,
    /// A variable without braces, which ends there.
    Variable(usize),
    /// Something that has to be closed.
    Opens(Open),
}

/// Reads the `$` at `at`. Directly in double quotes, `$'` and `$"` are a `$` and then a quote.
fn dollar(text: &[u8], at: usize, in_double: bool) -> Dollar {
    match text.get(at + 1) {
        Some(b'(') => Dollar::Opens(Open::Paren),
        Some(b'{') => Dollar::Opens(Open::Param),
        Some(b'\'') if !in_double => Dollar::Opens(Open::Ansi),
        Some(b'"') if !in_double => Dollar::Opens(Open::Double),
        Some(b) if b.is_ascii_digit() || b"@*#?-$!".contains(b) => Dollar::Variable(at + 2),
        _ => match name_end(text, at + 1) {
            end if end > at + 1 => Dollar::Variable(end),
            _ => Dollar::Text,
        },
    }
}

/// A `{…}` in a word.
struct Group {
    /// The group it is directly in.
    parent: Option<usize>,
    /// It has a comma of its own.
    list: bool,
    /// It is a whole part of the word's list, up to its `{`: nothing stands before it.
    starts_part: bool,
    /// The same, after its `}`.
    ends_part: bool,
    /// It is a list, and a whole part of one that is split, or the whole word.
    split: bool,
}

/// The parts of `word`, which starts at `start`, as positions in the text; `None` when the word is
/// not a brace list, or its braces do not balance. A list that is only a piece of a part
/// (`{git,pu{sh,}}`) stays in it.
fn brace_parts(word: &Word, start: usize) -> Option<Vec<(usize, usize)>> {
    if word.braces.first() != Some(&(start, b'{')) {
        return None;
    }
    let mut groups: Vec<Group> = Vec::new();
    // The group each brace and comma belongs to, in their order.
    let mut owners: Vec<Option<usize>> = Vec::with_capacity(word.braces.len());
    let mut current: Option<usize> = None;
    for (n, &(at, b)) in word.braces.iter().enumerate() {
        match b {
            b'{' => {
                let before = n.checked_sub(1).and_then(|p| word.braces.get(p));
                groups.push(Group {
                    parent: current,
                    list: false,
                    starts_part: at == start
                        || before.is_some_and(|&(p, c)| p + 1 == at && c != b'}'),
                    ends_part: false,
                    split: false,
                });
                current = Some(groups.len() - 1);
                owners.push(current);
            }
            b'}' => {
                let group = groups.get_mut(current?)?;
                let after = word.braces.get(n + 1);
                group.ends_part =
                    at + 1 == word.end || after.is_some_and(|&(p, c)| p == at + 1 && c != b'{');
                owners.push(current);
                current = group.parent;
            }
            _ => {
                if let Some(group) = current.and_then(|g| groups.get_mut(g)) {
                    group.list = true;
                }
                owners.push(current);
            }
        }
    }
    if current.is_some() {
        return None;
    }
    // A group comes after the one it is in, so that one is already settled.
    for g in 0..groups.len() {
        let in_split = match groups.get(g)?.parent {
            Some(parent) => groups.get(parent)?.split,
            None => true,
        };
        let group = groups.get_mut(g)?;
        group.split = in_split && group.list && group.starts_part && group.ends_part;
    }
    if !groups.first()?.split {
        return None;
    }
    let mut parts = Vec::new();
    let mut from = start;
    for (&(at, _), owner) in word.braces.iter().zip(&owners) {
        if owner.and_then(|g| groups.get(g)).is_some_and(|g| g.split) {
            if at > from {
                parts.push((from, at));
            }
            from = at + 1;
        }
    }
    Some(parts)
}

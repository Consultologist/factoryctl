//! A second reading of a shell command, for the guard's shell-text rules: the command without
//! what can stand between its words and hide them from a pattern. `git 2>/dev/null push`,
//! `git $(true) push` and `{git,push}` all run `git push`.
//!
//! The scan knows bash's quotes, expansions and redirections, not its grammar. It keeps its own
//! stack of what is open, so a deeply nested command cannot overflow the guard's.

use std::borrow::Cow;

/// `cmd` with three things changed outside quotes:
///
/// - a redirection, its target included, becomes a space. Of a here-document only the marker
///   goes; its body is read as if it were commands;
/// - a word that is only expansions (`$x`, `${…}`, `$(…)`, `$((…))`, backticks, also inside double
///   quotes) becomes a space, since it can expand to nothing. One that is part of a longer word
///   stays;
/// - a word that is a brace list becomes its parts with spaces between them, nested lists included.
///   Expansions and empty quotes joined to the list (`{git,push}$x`) are read as empty.
///
/// Line continuations are joined first, as bash joins them ([`joined`]).
///
/// Comments and process substitutions stay as written. From the first word whose quotes or
/// expansions do not balance, the rest of the text does too, but for its line continuations.
///
/// This loses text, so it may only ever add refusals to those of the command as written: gone are
/// the files that redirections name, the commands inside a redirection's target (`> >(a)`,
/// `<<< "$(a)"`) and inside the expansions it removes, and what follows a `<` or `>` that is a
/// comparison (`[[ a > b ]]`, `((a > b))`).
///
/// Its limits: it does not look inside what it keeps, so a redirection in
/// `x=$(git 2>/dev/null push)` or `<(…)` is still there. An apostrophe in a here-document's body
/// can leave all that follows as written. The `)` of a `case` pattern inside `$(…)` is taken for
/// the end of the expansion, so what follows it can be misread or left as written.
pub fn simplified(cmd: &str) -> String {
    let cmd: &str = &joined(cmd);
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
        out.push_str(cmd.get(at..after_gap)?);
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
            if scan_word(part.as_bytes(), 0)?.literal {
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

/// `cmd` without its line continuations (a backslash and its newline), removed where bash removes
/// them: everywhere but in single quotes, `$'…'`, comments and the body of a here-document whose
/// delimiter is quoted.
fn joined(cmd: &str) -> Cow<'_, str> {
    if !cmd.contains("\\\n") {
        return Cow::Borrowed(cmd);
    }
    let text = cmd.as_bytes();
    let mut out: Vec<u8> = Vec::with_capacity(text.len());
    let mut nesting = Nesting::default();
    // Where in `out` the delimiter of each here-document whose body is still to come stands, and
    // whether its marker is `<<-`.
    let mut documents: Vec<(usize, bool)> = Vec::new();
    // Inside `((…))`, where `<<` is a shift.
    let mut arithmetic = false;
    let mut i = 0;
    loop {
        let joins = nesting.joins_lines();
        if joins {
            i = skip_continuations(text, i);
        }
        let Some(&b) = text.get(i) else {
            break;
        };
        // After a backslash the next byte is escaped, so it starts no continuation.
        let next_at = if joins && b != b'\\' {
            skip_continuations(text, i + 1)
        } else {
            i + 1
        };
        let next = text.get(next_at).copied();
        let (token, width) = nesting.read(b, next);
        if token == Token::Comment {
            let end = comment_end(text, i);
            out.extend(text.get(i..end).unwrap_or_default());
            i = end;
            continue;
        }
        if matches!(token, Token::Break | Token::Bracket) {
            match b {
                b'(' if out.last() == Some(&b'(') => arithmetic = true,
                b')' if next == Some(b')') => arithmetic = false,
                // `((a); b)` is no arithmetic; do not take it for one past its line.
                b'\n' => arithmetic = false,
                _ => {}
            }
        }
        out.push(b);
        i = next_at;
        if width == 2 {
            out.extend(next);
            i = next_at + 1;
        }
        if token != Token::Break {
            continue;
        }
        if b == b'<' && next == Some(b'<') {
            // The second `<` too, and then the third of `<<<` or the `-` of `<<-`.
            out.push(b'<');
            i = skip_continuations(text, next_at + 1);
            let third = text.get(i).copied().filter(|t| matches!(t, b'<' | b'-'));
            if let Some(third) = third {
                out.push(third);
                i += 1;
            }
            if third != Some(b'<') && !arithmetic {
                documents.push((out.len(), third == Some(b'-')));
            }
        } else if b == b'\n' {
            // A marker inside another's delimiter is part of that word, balanced or not. So no
            // text is read for two of them, however they are nested.
            let mut read_to = 0;
            for (at, strip_tabs) in std::mem::take(&mut documents) {
                if at < read_to {
                    continue;
                }
                let Some(delimiter) = Delimiter::read(&out, at, strip_tabs) else {
                    break;
                };
                read_to = delimiter.end;
                i = copy_body(text, i, &delimiter, !nesting.open.is_empty(), &mut out);
            }
        }
    }
    // Only ASCII is removed, so this is still UTF-8.
    match String::from_utf8(out) {
        Ok(joined) => Cow::Owned(joined),
        Err(_) => Cow::Borrowed(cmd),
    }
}

/// What ends a here-document's body.
struct Delimiter {
    /// The line, its quotes removed.
    line: Vec<u8>,
    /// It was quoted, so the body is text: nothing in it is joined.
    quoted: bool,
    /// The marker was `<<-`, so tabs before the line do not count.
    strip_tabs: bool,
    /// Where the delimiter ends, beside its marker.
    end: usize,
}

impl Delimiter {
    /// The delimiter after the marker that ends at `at`; `None` when there is none.
    fn read(text: &[u8], at: usize, strip_tabs: bool) -> Option<Delimiter> {
        let start = skip_blanks(text, at);
        let end = scan_word(text, start)?.end;
        let written = text.get(start..end).filter(|w| !w.is_empty())?;
        let line: Vec<u8> = written
            .iter()
            .copied()
            .filter(|b| !b"'\"\\".contains(b))
            .collect();
        Some(Delimiter {
            quoted: line.len() < written.len(),
            line,
            strip_tabs,
            end,
        })
    }

    /// `line` from where the delimiter is looked for.
    fn start<'a>(&self, line: &'a [u8]) -> &'a [u8] {
        let tabs = if self.strip_tabs {
            skip_while(line, 0, |b| b == b'\t')
        } else {
            0
        };
        line.get(tabs..).unwrap_or_default()
    }
}

/// Copies the here-document's body at `at` to `out`, its delimiter's line included, and returns
/// where that ends: the end of the text when the delimiter never comes, as in bash. Inside an
/// expansion (`nested`), a `)` may follow the delimiter.
fn copy_body(
    text: &[u8],
    at: usize,
    delimiter: &Delimiter,
    nested: bool,
    out: &mut Vec<u8>,
) -> usize {
    let mut i = at;
    while i < text.len() {
        let line = out.len();
        if nested {
            let rest = text.get(i..).unwrap_or_default();
            let from = delimiter.start(rest);
            if from
                .strip_prefix(delimiter.line.as_slice())
                .is_some_and(|after| after.starts_with(b")"))
            {
                let length = rest.len() - from.len() + delimiter.line.len();
                out.extend(rest.get(..length).unwrap_or_default());
                return i + length;
            }
        }
        // One line, or several joined into one.
        while let Some(&b) = text.get(i) {
            if b == b'\\' && !delimiter.quoted {
                let next = text.get(i + 1).copied();
                if next != Some(b'\n') {
                    out.push(b);
                    out.extend(next);
                }
                i += 2;
                continue;
            }
            out.push(b);
            i += 1;
            if b == b'\n' {
                break;
            }
        }
        let written = out.get(line..).unwrap_or_default();
        let written = written.strip_suffix(b"\n").unwrap_or(written);
        if delimiter.start(written) == delimiter.line {
            break;
        }
    }
    i.min(text.len())
}

/// The end of the line continuations at `at`.
fn skip_continuations(text: &[u8], mut at: usize) -> usize {
    while text.get(at) == Some(&b'\\') && text.get(at + 1) == Some(&b'\n') {
        at += 2;
    }
    at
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

/// The end of the digits, the `{name}` or the `{name[index]}` at `at`; `at` itself when there are
/// none.
fn descriptor_end(text: &[u8], at: usize) -> usize {
    if text.get(at) != Some(&b'{') {
        return skip_while(text, at, |b| b.is_ascii_digit());
    }
    let name = name_end(text, at + 1);
    if name == at + 1 {
        return at;
    }
    match text.get(name) {
        Some(b'}') => name + 1,
        Some(b'[') => scan_word(text, at)
            .map(|word| word.end)
            .filter(|&end| {
                text.get(name..end)
                    .is_some_and(|index| index.ends_with(b"]}"))
            })
            .unwrap_or(at),
        _ => at,
    }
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

/// The end of the spaces and tabs at `at`.
fn skip_blanks(text: &[u8], at: usize) -> usize {
    skip_while(text, at, |b| matches!(b, b' ' | b'\t'))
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
    /// Every `{`, `,` and `}` outside quotes and expansions.
    braces: Vec<Brace>,
    /// There is literal text after the last of `braces`.
    text_after_braces: bool,
}

/// A `{`, `,` or `}` of a word.
#[derive(Debug, Clone, Copy)]
struct Brace {
    at: usize,
    byte: u8,
    /// There is literal text between the one before it, or the word's start, and this one.
    after_text: bool,
}

impl Word {
    /// The word can expand to nothing, and then the command does not have it.
    fn only_expansions(&self) -> bool {
        self.expansion && !self.literal
    }
}

/// What is open at a point in the text.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Open {
    /// `'…'`
    Single,
    /// `$'…'`, where a backslash escapes.
    Ansi,
    /// `"…"`
    Double,
    /// `$(…)`, `<(…)`, `>(…)`
    Paren,
    /// A plain parenthesis inside one of those.
    Group,
    /// `${…}`
    Param,
    /// Backticks. As in bash, only an unescaped backtick ends them, quoted or not.
    Tick,
}

/// What the text at a point is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Token {
    /// Text that stands for itself, escaped or in quotes or not.
    Text,
    /// A quote that opens or closes.
    Quote,
    /// `$` and the first character of a variable's name.
    Variable,
    /// The start of `$(…)`, `${…}` or backticks.
    Expansion,
    /// The start of `<(…)` or `>(…)`.
    Process,
    /// The end of either, or a plain parenthesis inside one.
    Bracket,
    /// The `#` of a comment, which runs to the end of its line.
    Comment,
    /// A blank, a newline or an operator between words.
    Break,
}

/// Which quotes and expansions are open, read from left to right. The one reader of both scans:
/// [`joined`] and [`scan_word`].
#[derive(Debug, Default)]
struct Nesting {
    /// Innermost last.
    open: Vec<Open>,
    /// A word has begun, so a `#` is part of it and starts no comment.
    begun: bool,
}

impl Nesting {
    /// A line continuation here is removed.
    fn joins_lines(&self) -> bool {
        !matches!(self.open.last(), Some(Open::Single | Open::Ansi))
    }

    /// Reads `b`, which `next` follows: what it is, and how many of the two it takes. After a
    /// comment's `#`, the caller goes on from the end of the line.
    fn read(&mut self, b: u8, next: Option<u8>) -> (Token, usize) {
        let inside = self.open.last().copied();
        // Most things begin a word or go on with one; the others say so below.
        let had_begun = std::mem::replace(&mut self.begun, true);
        match (inside, b) {
            (Some(Open::Single | Open::Ansi), b'\'') => self.close(Token::Quote),
            (Some(Open::Single), _) => (Token::Text, 1),
            (_, b'\\') => (Token::Text, 2),
            (Some(Open::Ansi), _) => (Token::Text, 1),
            (Some(Open::Tick), b'`') => self.close(Token::Bracket),
            (Some(Open::Tick), _) => (Token::Text, 1),
            (_, b'`') => self.opens(Open::Tick, Token::Expansion, 1),
            (_, b'$') => self.dollar(next),
            (Some(Open::Double), b'"') => self.close(Token::Quote),
            (_, b'"') => self.opens(Open::Double, Token::Quote, 1),
            (Some(Open::Double), _) => (Token::Text, 1),
            (_, b'\'') => self.opens(Open::Single, Token::Quote, 1),
            (Some(Open::Param), b'}') | (Some(Open::Paren), b')') => self.close(Token::Bracket),
            (Some(Open::Param), _) => (Token::Text, 1),
            // What is left is among words: in no quotes, or inside `$(…)`.
            (_, b'<' | b'>') if next == Some(b'(') => self.opens(Open::Paren, Token::Process, 2),
            (Some(_), b'(') => self.opens(Open::Group, Token::Bracket, 1),
            (Some(Open::Group), b')') => {
                self.begun = false;
                self.close(Token::Bracket)
            }
            (_, b'#') if !had_begun => {
                self.begun = false;
                (Token::Comment, 1)
            }
            (_, b' ' | b'\t' | b'\n' | b';' | b'&' | b'|' | b'<' | b'>' | b'(' | b')') => {
                self.begun = false;
                (Token::Break, 1)
            }
            _ => (Token::Text, 1),
        }
    }

    /// Reads a `$`. Directly in double quotes, `$'` and `$"` are a `$` and then a quote.
    fn dollar(&mut self, next: Option<u8>) -> (Token, usize) {
        let in_double = self.open.last() == Some(&Open::Double);
        match next {
            Some(b'(') => self.opens(Open::Paren, Token::Expansion, 2),
            Some(b'{') => self.opens(Open::Param, Token::Expansion, 2),
            Some(b'\'') if !in_double => self.opens(Open::Ansi, Token::Quote, 2),
            Some(b'"') if !in_double => self.opens(Open::Double, Token::Quote, 2),
            Some(b) if b.is_ascii_alphanumeric() || b"_@*#?-$!".contains(&b) => {
                (Token::Variable, 2)
            }
            _ => (Token::Text, 1),
        }
    }

    fn opens(&mut self, what: Open, token: Token, width: usize) -> (Token, usize) {
        self.open.push(what);
        self.begun = false;
        (token, width)
    }

    fn close(&mut self, token: Token) -> (Token, usize) {
        self.open.pop();
        (token, 1)
    }
}

/// The word at `at`, empty when a blank or an operator is there; `None` when its quotes or
/// expansions do not balance.
fn scan_word(text: &[u8], at: usize) -> Option<Word> {
    let mut word = Word::default();
    // The caller has read any comment at `at`.
    let mut nesting = Nesting {
        begun: true,
        ..Nesting::default()
    };
    let mut i = at;
    while let Some(&b) = text.get(i) {
        // Text of the word itself, not of an expansion in it. Quotes directly in the word are
        // never more than one deep.
        let bare = nesting.open.is_empty();
        let own = match nesting.open.last() {
            None => true,
            Some(Open::Single | Open::Ansi | Open::Double) => nesting.open.len() == 1,
            Some(_) => false,
        };
        let (token, width) = nesting.read(b, text.get(i + 1).copied());
        let mut end = i + width;
        match token {
            Token::Break if bare => break,
            Token::Text if bare && width == 1 && matches!(b, b'{' | b',' | b'}') => {
                word.braces.push(Brace {
                    at: i,
                    byte: b,
                    after_text: word.text_after_braces,
                });
                word.literal = true;
                word.text_after_braces = false;
            }
            Token::Text | Token::Process if own => {
                word.literal = true;
                word.text_after_braces = true;
            }
            Token::Variable => {
                word.expansion = true;
                end = end.max(name_end(text, i + 1));
            }
            Token::Expansion => word.expansion = true,
            Token::Comment => end = comment_end(text, i),
            Token::Text | Token::Process | Token::Quote | Token::Bracket | Token::Break => {}
        }
        i = end;
    }
    word.end = i.min(text.len());
    nesting.open.is_empty().then_some(word)
}

/// A `{…}` in a word.
struct Group {
    /// The group it is directly in.
    parent: Option<usize>,
    /// It has a comma of its own.
    list: bool,
    /// Nothing but what can be empty stands between its `{` and the start of the part it is in.
    starts_part: bool,
    /// The same, between its `}` and the end of that part.
    ends_part: bool,
    /// It is a list, and a whole part of one that is split, or the whole word.
    split: bool,
}

/// The parts of `word`, which starts at `start`, as positions in the text; `None` when the word is
/// not a brace list, or its braces do not balance. A list that is only a piece of a part
/// (`{git,pu{sh,}}`) stays in it. Expansions and empty quotes joined to a list are read as empty.
fn brace_parts(word: &Word, start: usize) -> Option<Vec<(usize, usize)>> {
    let mut groups: Vec<Group> = Vec::new();
    // The group each brace and comma belongs to, in their order.
    let mut owners: Vec<Option<usize>> = Vec::with_capacity(word.braces.len());
    let mut current: Option<usize> = None;
    for (n, brace) in word.braces.iter().enumerate() {
        match brace.byte {
            b'{' => {
                let before = n.checked_sub(1).and_then(|p| word.braces.get(p));
                groups.push(Group {
                    parent: current,
                    list: false,
                    starts_part: !brace.after_text
                        && match current {
                            Some(_) => before.is_some_and(|b| b.byte != b'}'),
                            None => before.is_none(),
                        },
                    ends_part: false,
                    split: false,
                });
                current = Some(groups.len() - 1);
                owners.push(current);
            }
            b'}' => {
                let group = groups.get_mut(current?)?;
                let after = word.braces.get(n + 1);
                group.ends_part = match group.parent {
                    Some(_) => after.is_some_and(|b| b.byte != b'{' && !b.after_text),
                    None => after.is_none() && !word.text_after_braces,
                };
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
    // Only expansions and empty quotes can follow the last brace, so that is no part.
    let mut parts = Vec::new();
    let mut from = start;
    for (brace, owner) in word.braces.iter().zip(&owners) {
        if owner.and_then(|g| groups.get(g)).is_some_and(|g| g.split) {
            if brace.at > from {
                parts.push((from, brace.at));
            }
            from = brace.at + 1;
        }
    }
    Some(parts)
}

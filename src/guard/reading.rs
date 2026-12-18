//! Other readings of a shell command, for the guard's shell-text rules: the command without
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
///   Expansions and empty quotes joined to the list (`{git,push}$x`) are read as empty.
///
/// A line continuation goes too, as in bash, or becomes a space between words.
///
/// Comments and process substitutions stay as written. From the first word whose quotes or
/// expansions do not balance, the rest of the text does too.
///
/// This loses text, so it may only ever add refusals to those of the command as written: gone are
/// the files that redirections name, the commands inside a redirection's target (`> >(a)`,
/// `<<< "$(a)"`) and inside the expansions it removes, and what follows a `<` or `>` that is a
/// comparison (`[[ a > b ]]`, `((a > b))`).
///
/// Its limits: it does not look inside what it keeps, so a redirection in
/// `x=$(git 2>/dev/null push)` or `<(…)` is still there ([`Reading`] reads those insides too). An
/// apostrophe in a here-document's body can leave all that follows as written. The `)` of a `case`
/// pattern inside `$(…)` is taken for the end of the expansion, so what follows it can be misread
/// or left as written. A line continuation inside an operator or between a `$` and its bracket is
/// not joined. The blunt [`Reading`] covers these.
pub fn simplified(cmd: &str) -> String {
    simplify(cmd, How::Careful, Words::AsWritten)
}

/// How a simplified text has the words it keeps.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Words {
    AsWritten,
    /// Without quotes and backslashes, and with [`INNER`] for what would end the word without them.
    Whole,
}

/// Stands in a word for a blank or an operator that is part of it. It is a control character, so
/// no command has it, and not a letter or `_`, so a name next to it still starts or ends there
/// (`query={ mergePullRequest }`). The rules' patterns write it `\x01`.
pub const INNER: char = '\u{1}';

/// How much of bash's quoting a scan follows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum How {
    /// Quotes, comments and expansions.
    Careful,
    /// Expansions only: the text has no quotes or backslashes left, and a `#` is nothing special.
    Blunt,
    /// Not even expansions, for the rest of a blunt text from where they do not balance.
    Flat,
}

/// A command split into the texts that are commands of their own: the inside of each expansion,
/// inner ones first, then the command itself. An inside has only the brackets of the expansions in
/// it, so no text is in two insides and the work stays linear.
///
/// The careful one follows quotes and comments, and can be misled about where they end. The blunt
/// one follows neither, so nothing can hide behind a quote or a here-document, but ordinary prose
/// looks like commands to it.
#[derive(Debug)]
pub struct Reading {
    texts: Vec<String>,
    how: How,
}

/// What a [`Reading`]'s words are.
#[derive(Debug, PartialEq, Eq)]
pub enum Token {
    /// A word, without its quotes and backslashes.
    Word {
        text: String,
        /// It holds an expansion or a brace list, so what it says is known only to the shell.
        unreadable: bool,
        /// It, or the redirection it stands for, goes on into an expansion that the reading no
        /// longer follows, so what comes next may belong to it and not to the command.
        cut: bool,
    },
    /// The end of a command.
    End,
}

/// Stands between the texts of a [`Reading`]. The rules' patterns let a command's options go on
/// over a newline and take one more word as a value, so it takes two words to end one.
const BETWEEN: &str = "\n; ;\n";

/// The texts of a [`Reading`] as one, for a pattern, which cannot go on from one into the next.
pub fn together(texts: &[String]) -> String {
    texts.join(BETWEEN)
}

impl Reading {
    /// `cmd` read with its quotes and comments.
    pub fn careful(cmd: &str) -> Reading {
        Reading {
            texts: split(cmd.to_string(), How::Careful),
            how: How::Careful,
        }
    }

    /// `cmd` read without its line continuations, then without its quotes and backslashes.
    pub fn blunt(cmd: &str) -> Reading {
        let text = cmd.replace("\\\n", "").replace(['\'', '"', '\\'], "");
        Reading {
            texts: split(text, How::Blunt),
            how: How::Blunt,
        }
    }

    /// Every text as [`simplified`] reads one, apart from each other.
    pub fn simplified(&self) -> String {
        together(&self.simplified_texts())
    }

    /// The texts of [`Reading::simplified`], one by one.
    pub fn simplified_texts(&self) -> Vec<String> {
        self.texts_with(Words::AsWritten)
    }

    /// The same, but each word is without its quotes and still one word to a pattern:
    /// `git -C "my dir" "push"` has a value without a blank, and a plain `push`.
    pub fn simplified_whole_words(&self) -> String {
        together(&self.simplified_whole_word_texts())
    }

    /// The texts of [`Reading::simplified_whole_words`], one by one.
    pub fn simplified_whole_word_texts(&self) -> Vec<String> {
        self.texts_with(Words::Whole)
    }

    fn texts_with(&self, words: Words) -> Vec<String> {
        self.texts
            .iter()
            .map(|text| simplify(text, self.how, words))
            .collect()
    }

    /// The file that every redirection with a `>` names, without its quotes and backslashes but
    /// with its expansions whole: `$(git rev-parse --show-toplevel)/a`.
    pub fn targets(&self) -> impl Iterator<Item = String> + '_ {
        self.texts.iter().flat_map(|text| {
            Pieces::new(text, self.how).filter_map(|piece| match piece.kind {
                Kind::Redirection(to) if to.writes => Some(
                    unquoted(text, to.start, &to.target)
                        .map(|(_, c)| c)
                        .collect(),
                ),
                _ => None,
            })
        })
    }

    /// The words of every text, without comments, and without redirections but those that are
    /// cut. A word that is a brace list gives its parts, the first of them unreadable.
    pub fn words(&self) -> impl Iterator<Item = Token> + '_ {
        self.texts.iter().flat_map(|text| {
            Pieces::new(text, self.how)
                .flat_map(|piece| tokens(text, &piece))
                .chain([Token::End])
        })
    }
}

/// `text` and the insides of its expansions. Three rounds find them all: one reads every inside
/// but those in backticks, which the scan passes over, and no backticks can be in those. The fixed
/// number keeps the work linear whatever the text is.
fn split(text: String, how: How) -> Vec<String> {
    let mut rounds = vec![vec![text]];
    for _ in 0..2 {
        let insides = rounds
            .last()
            .into_iter()
            .flatten()
            .flat_map(|text| insides(text, how))
            .collect();
        rounds.push(insides);
    }
    rounds.into_iter().rev().flatten().collect()
}

/// The inside of every expansion in `text`, each without the insides of those in it.
fn insides(text: &str, how: How) -> Vec<String> {
    let mut texts = Vec::new();
    // Those not yet found to be in another one. An inner one comes before the one it is in.
    let mut apart: Vec<Span> = Vec::new();
    for (start, end) in Pieces::new(text, how).flat_map(|piece| piece.insides) {
        let mut inner = apart.len();
        while inner
            .checked_sub(1)
            .and_then(|last| apart.get(last))
            .is_some_and(|&(s, _)| s >= start)
        {
            inner -= 1;
        }
        let mut inside = String::new();
        let mut from = start;
        for (s, e) in apart.split_off(inner) {
            inside.push_str(text.get(from..s).unwrap_or_default());
            from = e;
        }
        inside.push_str(text.get(from..end).unwrap_or_default());
        texts.push(inside);
        apart.push((start, end));
    }
    texts
}

/// What `piece` of `text` is to a [`Reading`]'s words.
fn tokens(text: &str, piece: &Piece) -> Vec<Token> {
    let unscanned = |start: usize, end: usize| Token::Word {
        text: text.get(start..end).unwrap_or_default().to_string(),
        unreadable: true,
        cut: true,
    };
    let word = match &piece.kind {
        Kind::Word(word) => word,
        Kind::Redirection(to) if to.cut => return vec![unscanned(piece.start, piece.end)],
        Kind::Operator | Kind::Unread => return vec![Token::End],
        Kind::Redirection(_) | Kind::Gap | Kind::Comment => return Vec::new(),
    };
    let token = |text: &str, start: usize, word: &Word, unreadable: bool| Token::Word {
        text: unquoted(text, start, word).map(|(_, c)| c).collect(),
        unreadable: unreadable || word.expansion || word.escapes || word.has_brace_list(text),
        cut: word.cut,
    };
    let Some(parts) = brace_parts(word, piece.start) else {
        return vec![token(text, piece.start, word, false)];
    };
    parts
        .into_iter()
        .enumerate()
        .map(|(n, (start, end))| {
            let part = text.get(start..end).unwrap_or_default();
            match scan_word(part.as_bytes(), 0, piece.how) {
                Some(word) => token(part, 0, &word, n == 0),
                None => unscanned(start, end),
            }
        })
        .collect()
}

/// `text` as [`simplified`] describes, with its words as `words` says.
fn simplify(text: &str, how: How, words: Words) -> String {
    let mut out = String::with_capacity(text.len());
    for piece in Pieces::new(text, how) {
        if write_simplified(text, &piece, words, &mut out).is_none() {
            out.push_str(text.get(piece.start..piece.end).unwrap_or_default());
        }
    }
    out
}

/// Writes the simplified reading of `piece` to `out`.
fn write_simplified(text: &str, piece: &Piece, words: Words, out: &mut String) -> Option<()> {
    let written = text.get(piece.start..piece.end)?;
    let word = match &piece.kind {
        Kind::Redirection(_) => {
            out.push(' ');
            return Some(());
        }
        Kind::Gap => {
            // A line continuation joins lines, so it reads as a blank.
            out.push_str(&written.replace("\\\n", " "));
            return Some(());
        }
        Kind::Comment | Kind::Operator | Kind::Unread => {
            out.push_str(written);
            return Some(());
        }
        Kind::Word(word) => word,
    };
    if let Some(parts) = brace_parts(word, piece.start) {
        for (start, end) in parts {
            out.push(' ');
            let part = text.get(start..end)?;
            let word = scan_word(part.as_bytes(), 0, piece.how)?;
            if word.literal {
                push_word(out, part, 0, &word, words)?;
            }
        }
    } else if word.only_expansions() {
        out.push(' ');
    } else {
        push_word(out, text, piece.start, word, words)?;
    }
    Some(())
}

/// Writes `word`, which starts at `start` in `text`, as `words` says, without its line
/// continuations.
fn push_word(out: &mut String, text: &str, start: usize, word: &Word, words: Words) -> Option<()> {
    if words == Words::Whole {
        let mut ticks = word.ticks.iter().copied().peekable();
        for (at, c) in unquoted(text, start, word) {
            // Backticks read as `$(…)`, so a pattern can tell them from a quoted blank.
            if ticks.next_if_eq(&at).is_some() {
                out.push('$');
            }
            out.push(match c {
                ';' | '&' | '|' | '(' | ')' | '<' | '>' | '`' => INNER,
                // Every blank of the patterns' `\s`, which are more than the shell's.
                c if c.is_whitespace() => INNER,
                c => c,
            });
        }
        return Some(());
    }
    let mut from = start;
    for &at in &word.continuations {
        out.push_str(text.get(from..at)?);
        from = at + 2;
    }
    out.push_str(text.get(from..word.end)?);
    Some(())
}

/// The characters of `word`, which starts at `start` in `text`, and where each is, without its
/// line continuations, quotes and backslashes, and without the `$` of `$'…'` and `$"…"`.
fn unquoted<'a>(
    text: &'a str,
    start: usize,
    word: &'a Word,
) -> impl Iterator<Item = (usize, char)> + 'a {
    // A continuation's newline, and that `$`. Both lists are in order, and so are the characters.
    let mut newlines = word.continuations.iter().map(|at| at + 1).peekable();
    let mut dollars = word.quote_dollars.iter().copied().peekable();
    text.get(start..word.end)
        .unwrap_or_default()
        .char_indices()
        .filter_map(move |(i, c)| {
            let at = start + i;
            let dropped = newlines.next_if_eq(&at).is_some() || dollars.next_if_eq(&at).is_some();
            (!dropped && !matches!(c, '\'' | '"' | '\\')).then_some((at, c))
        })
}

/// Where something starts and ends in a text.
type Span = (usize, usize);

/// One thing between words, or a word.
#[derive(Debug)]
struct Piece {
    start: usize,
    end: usize,
    kind: Kind,
    /// How it was read: a blunt text's pieces are flat from where it does not balance.
    how: How,
    /// The insides of the expansions in it, an inner one before the one it is in.
    insides: Vec<Span>,
}

#[derive(Debug)]
enum Kind {
    Redirection(Redirection),
    /// Blanks and line continuations.
    Gap,
    Comment,
    Word(Word),
    /// A newline, `;`, `&`, `|`, `(` or `)`.
    Operator,
    /// The rest of a careful text, from a word that does not balance.
    Unread,
}

#[derive(Debug)]
struct Redirection {
    /// Where its target starts.
    start: usize,
    target: Word,
    /// Its target is cut, as a [`Word`] can be, or missing.
    cut: bool,
    /// Its operator has a `>`.
    writes: bool,
}

/// A text's pieces, in order, all of it.
struct Pieces<'a> {
    text: &'a [u8],
    at: usize,
    how: How,
}

impl Pieces<'_> {
    fn new(text: &str, how: How) -> Pieces<'_> {
        Pieces {
            text: text.as_bytes(),
            at: 0,
            how,
        }
    }
}

impl Iterator for Pieces<'_> {
    type Item = Piece;

    fn next(&mut self) -> Option<Piece> {
        if self.at >= self.text.len() {
            return None;
        }
        let mut piece = piece(self.text, self.at, self.how);
        if piece.is_none() && self.how == How::Blunt {
            self.how = How::Flat;
            piece = self::piece(self.text, self.at, self.how);
        }
        let piece = piece.unwrap_or(Piece {
            start: self.at,
            end: self.text.len(),
            kind: Kind::Unread,
            how: self.how,
            insides: Vec::new(),
        });
        self.at = piece.end;
        Some(piece)
    }
}

/// The piece at `at`, which is not inside a word and not the end; `None` when it does not balance.
fn piece(text: &[u8], at: usize, how: How) -> Option<Piece> {
    let made = |end: usize, kind: Kind, insides: Vec<Span>| Piece {
        start: at,
        end,
        kind,
        how,
        insides,
    };
    if let Some((to, insides)) = redirection(text, at, how)? {
        return Some(made(to.target.end, Kind::Redirection(to), insides));
    }
    let after_gap = skip_blanks(text, at);
    if after_gap > at {
        return Some(made(after_gap, Kind::Gap, Vec::new()));
    }
    if how == How::Careful && text.get(at) == Some(&b'#') {
        return Some(made(comment_end(text, at), Kind::Comment, Vec::new()));
    }
    let mut word = scan_word(text, at, how)?;
    if word.end == at {
        return Some(made(at + 1, Kind::Operator, Vec::new()));
    }
    let insides = std::mem::take(&mut word.insides);
    Some(made(word.end, Kind::Word(word), insides))
}

/// The redirection at `at`, which ends with its target, and the insides of the expansions in it;
/// `Some(None)` when there is none here, and `None` when it does not balance. `at` must not be
/// inside a word: a descriptor (`2>`, `{fd}>`) is one only as a word of its own.
fn redirection(text: &[u8], at: usize, how: How) -> Option<Option<(Redirection, Vec<Span>)>> {
    let (descriptor, mut insides) = descriptor_end(text, at, how);
    let operator = match redirection_operator(text, descriptor) {
        Some(end) => end,
        None => match (text.get(at), text.get(at + 1)) {
            (Some(b'&'), Some(b'>')) if text.get(at + 2) == Some(&b'>') => at + 3,
            (Some(b'&'), Some(b'>')) => at + 2,
            _ => return Some(None),
        },
    };
    let start = skip_blanks(text, operator);
    let mut target = scan_word(text, start, how)?;
    insides.append(&mut target.insides);
    // No target at all: a stray backtick before it was paired with the one that starts it, or it is
    // a process substitution, which the flat scan takes for operators. Or it is the end of a
    // `<command>` in ordinary text, which hides nothing.
    let rest = text.get(start..).unwrap_or_default();
    let substitution = rest.starts_with(b"<(") || rest.starts_with(b">(");
    let no_target =
        how != How::Careful && target.end == start && (substitution || !closes_bracket(text, at));
    let to = Redirection {
        start,
        cut: target.cut || no_target,
        writes: text
            .get(descriptor..operator)
            .is_some_and(|operator| operator.contains(&b'>')),
        target,
    };
    Some(Some((to, insides)))
}

/// At `at` is the `>` of a `<word>`.
fn closes_bracket(text: &[u8], at: usize) -> bool {
    let before = text.get(..at).unwrap_or_default();
    let end = before
        .iter()
        .rposition(|b| b.is_ascii_whitespace() || matches!(b, b'<' | b'>' | b';' | b'&' | b'|'));
    text.get(at) == Some(&b'>')
        && end.is_some_and(|end| end + 1 < at && before.get(end) == Some(&b'<'))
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

/// The end of the digits, the `{name}` or the `{name[index]}` at `at`, with the line continuations
/// that follow it, and the insides of the expansions in the index; `at` itself when there are none.
fn descriptor_end(text: &[u8], at: usize, how: How) -> (usize, Vec<Span>) {
    let none = (at, Vec::new());
    let (end, insides) = if text.get(at) == Some(&b'{') {
        let name = name_end(text, at + 1);
        match text.get(name) {
            Some(b'}') if name > at + 1 => (name + 1, Vec::new()),
            Some(b'[') if name > at + 1 => match scan_word(text, at, how) {
                Some(word)
                    if text
                        .get(name..word.end)
                        .is_some_and(|index| index.ends_with(b"]}")) =>
                {
                    (word.end, word.insides)
                }
                _ => none,
            },
            _ => none,
        }
    } else {
        (skip_while(text, at, |b| b.is_ascii_digit()), Vec::new())
    };
    if end == at {
        return (at, insides);
    }
    (skip_continuations(text, end), insides)
}

/// The end of the line continuations at `at`.
fn skip_continuations(text: &[u8], mut at: usize) -> usize {
    while text.get(at) == Some(&b'\\') && text.get(at + 1) == Some(&b'\n') {
        at += 2;
    }
    at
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
    /// An expansion starts in it that a flat scan does not follow, so where it ends is not known.
    cut: bool,
    /// It holds text that is not an expansion, quoted or not. Empty quotes are no text.
    literal: bool,
    /// Every `{`, `,` and `}` outside quotes and expansions.
    braces: Vec<Brace>,
    /// There is literal text after the last of `braces`.
    text_after_braces: bool,
    /// Where each line continuation is (a backslash and its newline), outside single quotes.
    continuations: Vec<usize>,
    /// Where each `$` of `$'…'` and `$"…"` is. It is part of the quotes.
    quote_dollars: Vec<usize>,
    /// Where each backtick that opens an expansion is.
    ticks: Vec<usize>,
    /// It has a `$'…'` of its own with a backslash in it, which can stand for any character.
    escapes: bool,
    /// The inside of each expansion, an inner one before the one it is in. Of `${…}` it is what
    /// follows the variable's name. Empty ones are left out.
    insides: Vec<Span>,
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

    /// There are braces that bash may make several words of, or other text: `pu{sh,}`,
    /// `pus{h..h}`.
    fn has_brace_list(&self, text: &str) -> bool {
        let first = self.braces.iter().find(|b| b.byte == b'{');
        let last = self.braces.iter().rfind(|b| b.byte == b'}');
        let (Some(first), Some(last)) = (first, last) else {
            return false;
        };
        text.get(first.at..last.at)
            .is_some_and(|inside| inside.contains(',') || inside.contains(".."))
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
    /// `$(…)`, `<(…)`, `>(…)`
    Paren,
    /// A plain parenthesis inside one of those.
    Group,
    /// `${…}`
    Param,
    /// Backticks. As in bash, only an unescaped backtick ends them, quoted or not.
    Tick,
}

/// The word at `at`, empty when a blank or an operator is there; `None` when its quotes or
/// expansions do not balance.
fn scan_word(text: &[u8], at: usize, how: How) -> Option<Word> {
    let mut word = Word::default();
    // Innermost last, each with where its inside starts.
    let mut open: Vec<(Open, usize)> = Vec::new();
    // Inside `$(…)`: a word of its commands has begun, so a `#` is part of it and no comment.
    let mut begun = false;
    let mut i = at;
    while let Some(&b) = text.get(i) {
        let next = text.get(i + 1).copied();
        let inside = open.last().map(|&(what, _)| what);
        // Text of the word itself, not of an expansion in it. Quotes directly in the word are
        // never more than one deep.
        let own = match inside {
            None => true,
            Some(Open::Single | Open::Ansi | Open::Double) => open.len() == 1,
            Some(_) => false,
        };
        // Most things begin a word or go on with one; the others say so below.
        let had_begun = std::mem::replace(&mut begun, true);
        // How many bytes this takes, and whether they are text.
        let (taken, literal) = match (inside, b) {
            (Some(Open::Single), b'\'') | (Some(Open::Ansi), b'\'') => {
                open.pop();
                (1, false)
            }
            (Some(Open::Single), _) => (1, true),
            (Some(Open::Ansi), b'\\') => {
                word.escapes |= own;
                (2, true)
            }
            (Some(Open::Ansi), _) => (1, true),
            (_, b'\\') if next == Some(b'\n') => {
                word.continuations.push(i);
                begun = had_begun;
                (2, false)
            }
            (_, b'\\') => (2, true),
            (Some(Open::Tick), b'`') => {
                close(text, &mut open, i, &mut word.insides);
                (1, false)
            }
            (Some(Open::Tick), _) => (1, true),
            (_, b'`') if how == How::Flat => {
                word.expansion = true;
                word.cut = true;
                (1, true)
            }
            (_, b'`') => {
                word.expansion = true;
                word.ticks.push(i);
                open.push((Open::Tick, i + 1));
                (1, false)
            }
            (_, b'$') => match dollar(text, i, inside == Some(Open::Double)) {
                Dollar::Text => (1, true),
                Dollar::Variable(end) => {
                    word.expansion = true;
                    (end - i, false)
                }
                Dollar::Opens(_) if how == How::Flat => {
                    word.expansion = true;
                    word.cut = true;
                    (1, true)
                }
                Dollar::Opens(what) => {
                    if matches!(what, Open::Paren | Open::Param) {
                        word.expansion = true;
                    } else {
                        word.quote_dollars.push(i);
                    }
                    open.push((what, i + 2));
                    begun = false;
                    (2, false)
                }
            },
            (Some(Open::Double), b'"') => {
                open.pop();
                (1, false)
            }
            (_, b'"') => {
                open.push((Open::Double, i + 1));
                (1, false)
            }
            (Some(Open::Double), _) => (1, true),
            (_, b'\'') => {
                open.push((Open::Single, i + 1));
                (1, false)
            }
            (Some(Open::Param), b'}') | (Some(Open::Paren), b')') => {
                close(text, &mut open, i, &mut word.insides);
                (1, false)
            }
            (None | Some(Open::Paren | Open::Group), b'<' | b'>')
                if next == Some(b'(') && how != How::Flat =>
            {
                open.push((Open::Paren, i + 2));
                begun = false;
                (2, true)
            }
            (Some(Open::Paren | Open::Group), b'(') => {
                open.push((Open::Group, i + 1));
                begun = false;
                (1, false)
            }
            (Some(Open::Group), b')') => {
                open.pop();
                begun = false;
                (1, false)
            }
            (Some(Open::Paren | Open::Group), b'#') if !had_begun && how == How::Careful => {
                begun = false;
                (comment_end(text, i) - i, false)
            }
            (
                Some(Open::Paren | Open::Group),
                b' ' | b'\t' | b'\n' | b';' | b'&' | b'|' | b'<' | b'>',
            ) => {
                begun = false;
                (1, false)
            }
            (Some(_), _) => (1, true),
            (None, b' ' | b'\t' | b'\n' | b';' | b'&' | b'|' | b'<' | b'>' | b'(' | b')') => break,
            (None, b'{' | b',' | b'}') => {
                word.braces.push(Brace {
                    at: i,
                    byte: b,
                    after_text: word.text_after_braces,
                });
                word.literal = true;
                word.text_after_braces = false;
                (1, false)
            }
            (None, _) => (1, true),
        };
        word.literal |= own && literal;
        word.text_after_braces |= own && literal;
        i += taken;
    }
    word.end = i.min(text.len());
    open.is_empty().then_some(word)
}

/// Closes the innermost open expansion at `end`, and keeps its inside if there is any.
fn close(text: &[u8], open: &mut Vec<(Open, usize)>, end: usize, insides: &mut Vec<Span>) {
    let Some((what, mut start)) = open.pop() else {
        return;
    };
    if what == Open::Param {
        // `${HOME}` is not the bare word `HOME`, which a rule refuses.
        let mark = skip_while(text, start, |b| matches!(b, b'#' | b'!'));
        start = name_end(text, mark);
    }
    if start < end {
        insides.push((start, end));
    }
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

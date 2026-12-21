//! How much text a LaTeX source holds, measured apart from the reader: the
//! words of its body, and its title, authors and dates, without comments,
//! commands' names and the arguments that are no text. The reader warns
//! where what it read holds next to none of it (#170), and the test
//! `text_loss` looks for each word in what it read.
//!
//! A word is three letters or more.

use super::{conditionals, layout, listings, verbatim};
use crate::converter::document::native::ast::{Block, Document, Inline};

/// How many times as many letters as what's read of it a source's text
/// may hold before what's read is next to none of it (see
/// [`next_to_none_read`]).
const MOSTLY_LOST: usize = 10;

/// The letters of `doc`, a reading of `source`, and of `source`'s words,
/// where it holds fewer than one in [`MOSTLY_LOST`] of them: a document read
/// as next to nothing though its source holds text, whatever lost it
/// (#170). A branch the reader doesn't read (see
/// [`conditionals::keep_else`]) is none of its text, and a document of
/// definitions alone holds none.
pub(super) fn next_to_none_read(source: &str, doc: &Document) -> Option<(usize, usize)> {
    let mut listing_lengths = listings::Lengths::default();
    let source = conditionals::keep_else(source, |command, after| {
        listing_lengths.length(command, after)
    });
    let in_source: usize = source_words(&source)
        .iter()
        .map(|word| word.text.chars().count())
        .sum();
    let read = document_letters(doc);
    (read.saturating_mul(MOSTLY_LOST) < in_source).then_some((read, in_source))
}

/// How many letters `text` holds.
fn letters(text: &str) -> usize {
    text.chars().filter(|c| c.is_alphabetic()).count()
}

/// How many letters `doc` holds, in its title, authors and date, and in its
/// blocks' text, code and formulas, as its source's are counted.
fn document_letters(doc: &Document) -> usize {
    let meta = &doc.meta;
    let fields = meta.title.iter().chain(&meta.authors).chain(&meta.date);
    fields.map(|field| letters(field)).sum::<usize>() + blocks_letters(&doc.blocks)
}

fn blocks_letters(blocks: &[Block]) -> usize {
    blocks
        .iter()
        .map(|block| match block {
            Block::Heading { content, .. } | Block::Paragraph(content) => inlines_letters(content),
            Block::Quote(blocks)
            | Block::FootnoteDefinition {
                content: blocks, ..
            } => blocks_letters(blocks),
            Block::List(list) => list
                .items
                .iter()
                .map(|item| blocks_letters(&item.content))
                .sum(),
            Block::Table(table) => table
                .header
                .iter()
                .chain(table.rows.iter().flatten())
                .map(|cell| inlines_letters(cell))
                .sum(),
            Block::Code { code: text, .. } | Block::Math(text) | Block::Raw { text, .. } => {
                letters(text)
            }
            Block::ThematicBreak => 0,
        })
        .sum()
}

fn inlines_letters(inlines: &[Inline]) -> usize {
    inlines
        .iter()
        .map(|inline| match inline {
            Inline::Text(text)
            | Inline::Code(text)
            | Inline::Math(text)
            | Inline::Raw { text, .. }
            | Inline::Image { alt: text, .. } => letters(text),
            Inline::Emph(content)
            | Inline::Strong(content)
            | Inline::Strikethrough(content)
            | Inline::Superscript(content)
            | Inline::Subscript(content)
            | Inline::Link { content, .. } => inlines_letters(content),
            Inline::LineBreak | Inline::SoftBreak | Inline::FootnoteRef(_) => 0,
        })
        .sum()
}

/// Commands whose arguments are no text, and how many to pass by, each a
/// group or a command, after a star and arguments in brackets.
const NO_TEXT: &[(&str, usize)] = &[
    ("\\label", 1),
    ("\\ref", 1),
    ("\\eqref", 1),
    ("\\pageref", 1),
    ("\\autoref", 1),
    ("\\cref", 1),
    ("\\Cref", 1),
    ("\\cite", 1),
    ("\\citep", 1),
    ("\\citet", 1),
    ("\\nocite", 1),
    ("\\end", 1),
    ("\\includegraphics", 1),
    ("\\usepackage", 1),
    ("\\bibliographystyle", 1),
    ("\\bibliography", 1),
    ("\\vspace", 1),
    ("\\hspace", 1),
    ("\\color", 1),
    ("\\textcolor", 1),
    ("\\setcounter", 1),
    // Its name and title, and the counter it's numbered within after them
    // (see `no_text_length`); and a box's name and options.
    ("\\newtheorem", 2),
    ("\\newtcolorbox", 2),
    ("\\renewtcolorbox", 2),
    ("\\setlength", 2),
    ("\\addcontentsline", 3),
    ("\\newcommand", 2),
    ("\\renewcommand", 2),
    ("\\providecommand", 2),
    ("\\DeclareMathOperator", 2),
    ("\\newenvironment", 3),
    ("\\renewenvironment", 3),
    // Its name, then its parameters and its text (see `no_text_length`).
    ("\\def", 1),
    ("\\gdef", 1),
    ("\\edef", 1),
    ("\\xdef", 1),
];

/// Environments whose arguments after their name are no text, and how many.
const NO_TEXT_ENVIRONMENTS: &[(&str, usize)] = &[
    ("tabular", 1),
    ("array", 1),
    ("longtable", 1),
    ("tabular*", 2),
    ("tabularx", 2),
    // The kind of statement it is, and the name it's restated by.
    ("restatable", 2),
];

/// A word of a source's text (see [`source_words`]). Where it is and how
/// it's split are for the test `text_loss`, which looks for it.
#[cfg_attr(not(test), allow(dead_code))]
pub(super) struct Word<'a> {
    pub(super) text: &'a str,
    /// Where it is in the source.
    pub(super) at: usize,
    /// Whether a command or a group splits it, right before or after it.
    pub(super) split: bool,
    /// Whether it's right after an accent's command, which its first
    /// letter is then of: `M\"obius` is read `Möbius`.
    pub(super) accented: bool,
}

/// `source` with its comments as spaces, each of the bytes it takes, so
/// that what's after them is where it was.
fn without_comments(source: &str) -> String {
    let mut out = String::with_capacity(source.len());
    let mut in_comment = false;
    let mut backslashes = 0;
    for c in source.chars() {
        if c == '\n' {
            in_comment = false;
        } else if c == '%' && backslashes % 2 == 0 {
            in_comment = true;
        }
        backslashes = if c == '\\' { backslashes + 1 } else { 0 };
        if in_comment {
            out.extend(std::iter::repeat_n(' ', c.len_utf8()));
        } else {
            out.push(c);
        }
    }
    out
}

/// The words of `source`'s text: of its body, and its titles, authors and
/// dates, without comments, commands' names and the arguments that are no
/// text (see [`NO_TEXT`]).
pub(super) fn source_words(source: &str) -> Vec<Word<'_>> {
    let text = without_comments(source);
    let body_start = text.find("\\begin{document}").unwrap_or(0);
    let body_end = text[body_start..]
        .find("\\end{document}")
        .map_or(text.len(), |end| body_start + end);
    let mut spans = vec![(body_start, body_end)];
    for field in ["\\title", "\\author", "\\date"] {
        for (at, _) in text[..body_start].match_indices(field) {
            let start = at + field.len();
            spans.push((start, start + argument_length(&text[start..])));
        }
    }
    let mut words = Vec::new();
    for (start, end) in spans {
        let mut at = start;
        // Whether a word here runs on from a letter's command before it,
        // past spaces and braces.
        let mut after_letter = false;
        // Whether it runs on from a group of text right before it, as
        // `\"{o}dinger` and `{G}rothendieck` do: not one that's no text,
        // as `\begin{document}`'s, which is passed by whole.
        let mut after_group = false;
        // Whether it's right after an accent's command, past braces.
        let mut after_accent = false;
        while let Some(c) = text[at..end].chars().next() {
            if c == '\\' {
                let command = &text[at..at + command_length(&text[at..end])];
                at += command.len();
                at += no_text_length(command, &text[at..end]);
                after_letter = is_letter(command);
                after_accent = is_accent(command);
                after_group = false;
            } else if c.is_alphabetic() {
                let length = text[at..end]
                    .find(|c: char| !c.is_alphabetic())
                    .unwrap_or(end - at);
                let after = &text[at + length..end];
                let before_letter =
                    after.starts_with('\\') && is_letter(&after[..command_length(after)]);
                let before_group =
                    after.starts_with('}') && after[1..].starts_with(char::is_alphabetic);
                if text[at..at + length].chars().count() >= 3 {
                    words.push(Word {
                        text: &source[at..at + length],
                        at,
                        split: after_letter || after_group || before_letter || before_group,
                        accented: after_accent,
                    });
                }
                at += length;
                after_letter = false;
                after_accent = false;
                after_group = false;
            } else {
                after_letter &= matches!(c, ' ' | '{' | '}');
                after_accent &= matches!(c, ' ' | '{' | '}');
                after_group = c == '}';
                at += c.len_utf8();
            }
        }
    }
    words
}

/// Accents' commands, which make the letter after them another.
const ACCENTS: &[&str] = &[
    "'", "\"", "^", "`", "~", "=", ".", "H", "c", "v", "u", "d", "b", "k", "r", "t",
];

/// Commands that are letters of a word.
const LETTERS: &[&str] = &[
    "ss", "l", "L", "o", "O", "aa", "AA", "ae", "AE", "oe", "OE", "i", "j",
];

/// Whether `command` is an accent's (see [`ACCENTS`]).
fn is_accent(command: &str) -> bool {
    ACCENTS.contains(&&command[1..])
}

/// Whether `command` makes a letter of a word, or a word's letter of the
/// next: an accent's, or one that's a letter (see [`LETTERS`]).
fn is_letter(command: &str) -> bool {
    is_accent(command) || LETTERS.contains(&&command[1..])
}

/// How long the command `text` starts with is: a name of letters and `@`,
/// as in a package's, or a character.
fn command_length(text: &str) -> usize {
    let name = text[1..]
        .find(|c: char| !c.is_ascii_alphabetic() && c != '@')
        .unwrap_or(text.len() - 1);
    let symbol = text[1..].chars().next().map_or(0, char::len_utf8);
    1 + if name > 0 { name } else { symbol }
}

/// How much of `text`, after `command`, is its arguments that are no text:
/// those [`NO_TEXT`] says, and a layout command's (see [`layout`]). A false
/// branch is none either, to its `\fi`, as the parser skips it.
fn no_text_length(command: &str, text: &str) -> usize {
    match command {
        "\\begin" => return environment_length(text),
        "\\iffalse" => return verbatim::skipped(text),
        _ => {}
    }
    let listed = NO_TEXT.iter().find(|(no_text, _)| *no_text == command);
    let Some(count) = listed
        .map(|(_, count)| *count)
        .or_else(|| layout(command).map(|signature| signature.required))
    else {
        return 0;
    };
    let mut at = 0;
    for _ in 0..count {
        at += argument_length(&text[at..]);
    }
    if matches!(command, "\\def" | "\\gdef" | "\\edef" | "\\xdef") {
        // Its parameters, to its text's group.
        at += text[at..].find('{').unwrap_or(text.len() - at);
        at += argument_length(&text[at..]);
    }
    if command == "\\newtheorem" {
        at += brackets_length(&text[at..]);
    }
    at
}

/// How much of `text`, after `\begin`, is no text: the environment's name,
/// its options in brackets, and a table's columns (see
/// [`NO_TEXT_ENVIRONMENTS`]).
fn environment_length(text: &str) -> usize {
    let name_length = argument_length(text);
    let name = text[..name_length].trim().trim_matches(['{', '}']);
    let mut at = name_length + brackets_length(&text[name_length..]);
    let found = NO_TEXT_ENVIRONMENTS
        .iter()
        .find(|(environment, _)| *environment == name);
    for _ in 0..found.map_or(0, |(_, count)| *count) {
        at += argument_length(&text[at..]);
    }
    at
}

/// How long `text` is past spaces, a star and arguments in brackets.
fn brackets_length(text: &str) -> usize {
    let mut at = text.len() - text.trim_start().len();
    if text[at..].starts_with('*') {
        at += 1;
    }
    loop {
        at += text[at..].len() - text[at..].trim_start().len();
        if !text[at..].starts_with('[') {
            return at;
        }
        match text[at..].find(']') {
            Some(close) => at += close + 1,
            None => return at,
        }
    }
}

/// How long `text` is to the end of the argument it starts with, past
/// [`brackets_length`]: a group, or a command; none if it starts with
/// neither.
fn argument_length(text: &str) -> usize {
    let at = brackets_length(text);
    if text[at..].starts_with('\\') {
        return at + command_length(&text[at..]);
    }
    if !text[at..].starts_with('{') {
        return at;
    }
    let mut depth = 0;
    let mut chars = text[at..].char_indices();
    while let Some((offset, c)) = chars.next() {
        match c {
            '\\' => {
                chars.next();
            }
            '{' => depth += 1,
            '}' => {
                depth -= 1;
                if depth == 0 {
                    return at + offset + 1;
                }
            }
            _ => {}
        }
    }
    text.len()
}

#[cfg(test)]
mod tests {
    use super::super::{read, read_in};
    use super::*;
    use crate::converter::document::native::Warning;
    use std::path::Path;

    fn words(source: &str) -> Vec<&str> {
        source_words(source)
            .into_iter()
            .map(|word| word.text)
            .collect()
    }

    /// What defines, lays out or isn't read is no text.
    #[test]
    fn definitions_and_layout_are_no_text() {
        let source = "\\begin{document}\\gdef\\x{hidden}\\edef\\y#1{gone}\\newtheorem{thm}[shared]{Theorem}[section]\\newtheorem*{rem}{Remark}\\newtcolorbox[auto]{tip}[1][x]{title=#1}\\pagestyle{fancy}\\theoremstyle{definition}\\iffalse old \\ifx a b \\fi text \\fi kept\\end{document}";
        assert_eq!(words(source), ["kept"]);
    }

    /// A document read as next to none of its source's text is told by
    /// its letters, and one of definitions alone, or of a branch that
    /// isn't read, isn't.
    #[test]
    fn next_to_none_read_is_told() {
        let told = |source: &str| next_to_none_read(source, &read(source).0);
        assert_eq!(told("\\begin{document}Some text\\end{document}"), None);
        // A macro that drops what it's given, or a call the reader can't
        // follow, as `\load{one}`'s `\input`.
        assert_eq!(
            told("\\newcommand{\\gone}[1]{}\\begin{document}\\gone{Some lost text}\\end{document}"),
            Some((0, 12))
        );
        assert_eq!(
            told(
                "\\begin{document}\\newcommand{\\x}{Hello world}\\def\\y#1{More #1 words}\\gdef\\z{Text}\\end{document}"
            ),
            None
        );
        assert_eq!(
            told("\\begin{document}\\iffalse Old text\\else New\\fi\\end{document}"),
            None
        );
        // Code and formulas are text too, and so are the title's.
        assert_eq!(
            told(
                "\\title{A long title}\\begin{document}\\begin{lstlisting}\nint main;\\end{lstlisting}$abc$\\end{document}"
            ),
            None
        );
        assert_eq!(
            read_in("\\newcommand{\\gone}[1]{}\\gone{All lost}", Path::new("."))
                .1
                .iter()
                .map(Warning::message)
                .collect::<Vec<_>>(),
            ["1 document was read as next to none of its source's text: 0 letters of 7"]
        );
    }

    #[test]
    fn source_words_are_its_texts() {
        let source = "\\title{The Title}\\begin{document}Some text % a comment {\n\\label{key}\\cite[p.~3]{ref} \\textbf{bold} \\begin{figure}[h]end\\end{figure}\\end{document} after";
        assert_eq!(
            words(source),
            ["Some", "text", "bold", "end", "The", "Title"]
        );
        let source = "\\author{Ann Bee}\\author{Cid Dee}\\begin{document}\\def\\x@y#1{hidden}\\begin{tabular}{lrr}cell\\end{tabular}\\providecommand \\a@b [1]{gone}\\end{document}";
        assert_eq!(words(source), ["cell", "Ann", "Bee", "Cid", "Dee"]);
        // An end in a comment is none.
        let source = "\\begin{document}One % \\end{document}\nTwo 50\\% Three\\end{document}";
        assert_eq!(words(source), ["One", "Two", "Three"]);
    }

    /// An `\end{document}` with an odd count of backslashes before it ends
    /// the body there, and the one left is a command of its own.
    #[test]
    fn a_backslash_before_the_end_is_passed_by() {
        assert_eq!(words("\\begin{document}text\\\\end{document}"), ["text"]);
    }
}

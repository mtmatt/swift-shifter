//! LaTeX's counters for sections and theorems (#175): what numbers a
//! theorem `\newtheorem` defines, as LaTeX numbers it. A numbered heading
//! steps its level's counter, a theorem its own or the one it shares, and
//! stepping a counter sets back to 0 those numbered within it, and theirs.
//! A number is written as `\the<counter>` writes it: within a counter, that
//! one's number, a dot and its own (`4.1.2`), a part's in Roman numerals,
//! and a chapter's, or an article's section, in capitals after `\appendix`.
//! What a document's `\renewcommand{\thetheorem}` makes of a number isn't
//! read.

use std::collections::HashMap;

/// The counters of the sectioning commands, from the top level down, as
/// `SECTIONS` names their commands.
pub(super) const SECTION_COUNTERS: [&str; 7] = [
    "part",
    "chapter",
    "section",
    "subsection",
    "subsubsection",
    "paragraph",
    "subparagraph",
];

/// What `\newtheorem` defines: a theorem-like environment, and the command
/// of its name, which starts one too.
#[derive(Clone)]
pub(super) struct Theorem {
    /// What its head says before its number, TeX as written (`Problem`).
    pub(super) title: Vec<super::Piece>,
    /// The counter that numbers it; `None` for `\newtheorem*`'s, which have
    /// no number.
    pub(super) counter: Option<String>,
}

/// LaTeX's counters, by name, as far as the reader keeps them.
pub(super) struct Counters {
    values: HashMap<String, i64>,
    /// The counter each is numbered within, as `\newtheorem{x}{X}[section]`
    /// makes it, besides the sectioning counters' own (see
    /// [`Counters::parent`]). Only a counter defined anew is given one, and
    /// only one already defined: so none is ever within itself, at any
    /// remove, and following them ends.
    within: HashMap<String, String>,
    /// Whether the document's class has chapters, which its sections are
    /// numbered within.
    pub(super) chapters: bool,
    /// Whether `\appendix` was read.
    appendix: bool,
}

impl Default for Counters {
    fn default() -> Self {
        Counters {
            values: SECTION_COUNTERS
                .iter()
                .map(|counter| (counter.to_string(), 0))
                .collect(),
            within: HashMap::new(),
            chapters: false,
            appendix: false,
        }
    }
}

impl Counters {
    /// Defines `counter`, numbered within `within` if that's a counter
    /// already, unless it's defined already, as LaTeX would refuse it.
    pub(super) fn define(&mut self, counter: &str, within: Option<&str>) {
        if self.values.contains_key(counter) {
            return;
        }
        if let Some(within) = within.filter(|within| self.values.contains_key(*within)) {
            self.within.insert(counter.to_string(), within.to_string());
        }
        self.values.insert(counter.to_string(), 0);
    }

    /// Whether `counter` is defined.
    pub(super) fn has(&self, counter: &str) -> bool {
        self.values.contains_key(counter)
    }

    /// Adds 1 to `counter`, and sets back those within it (see
    /// [`Counters::reset_within`]).
    pub(super) fn step(&mut self, counter: &str) {
        if counter == "chapter" {
            self.chapters = true;
        }
        if let Some(value) = self.values.get_mut(counter) {
            *value = value.saturating_add(1);
            self.reset_within(counter);
        }
    }

    /// Sets `counter` to `value`, as `\setcounter` does, if it's defined;
    /// says whether it is.
    pub(super) fn set(&mut self, counter: &str, value: i64) -> bool {
        match self.values.get_mut(counter) {
            Some(set) => {
                *set = value;
                true
            }
            None => false,
        }
    }

    /// `\appendix`: the chapters, or an article's sections, start again,
    /// in capitals.
    pub(super) fn appendix(&mut self) {
        self.appendix = true;
        let top = if self.chapters { "chapter" } else { "section" };
        self.set(top, 0);
        self.reset_within(top);
    }

    /// Sets the counters within `counter` to 0, and those within them, as
    /// LaTeX's `\stepcounter` does.
    fn reset_within(&mut self, counter: &str) {
        let mut reset = vec![counter.to_string()];
        while let Some(parent) = reset.pop() {
            let children: Vec<String> = self
                .values
                .keys()
                .filter(|child| self.parent(child) == Some(parent.as_str()))
                .cloned()
                .collect();
            for child in children {
                self.values.insert(child.clone(), 0);
                reset.push(child);
            }
        }
    }

    /// The counter `counter` is numbered within: a sectioning counter's
    /// level above it (a book's chapter for its sections, none for its
    /// chapters, which parts don't set back), or what `\newtheorem` gave.
    fn parent(&self, counter: &str) -> Option<&str> {
        let level = SECTION_COUNTERS.iter().position(|level| *level == counter);
        match level {
            Some(0 | 1) => None,
            Some(2) => self.chapters.then_some("chapter"),
            Some(level) => Some(SECTION_COUNTERS[level - 1]),
            None => self.within.get(counter).map(String::as_str),
        }
    }

    /// `counter`'s number, as `\the<counter>` writes it.
    pub(super) fn the(&self, counter: &str) -> String {
        let value = self.values.get(counter).copied().unwrap_or(0);
        let lettered =
            self.appendix && (counter == "chapter" || (counter == "section" && !self.chapters));
        match self.parent(counter) {
            _ if counter == "part" => roman(value),
            _ if lettered => letter(value),
            Some(parent) => format!("{}.{value}", self.the(parent)),
            None => value.to_string(),
        }
    }
}

/// `value` in capital Roman numerals, as `\Roman` writes it; as digits
/// where it has none.
fn roman(value: i64) -> String {
    const NUMERALS: [(i64, &str); 13] = [
        (1000, "M"),
        (900, "CM"),
        (500, "D"),
        (400, "CD"),
        (100, "C"),
        (90, "XC"),
        (50, "L"),
        (40, "XL"),
        (10, "X"),
        (9, "IX"),
        (5, "V"),
        (4, "IV"),
        (1, "I"),
    ];
    if !(1..4000).contains(&value) {
        return value.to_string();
    }
    let mut left = value;
    let mut out = String::new();
    for (worth, numeral) in NUMERALS {
        while left >= worth {
            out.push_str(numeral);
            left -= worth;
        }
    }
    out
}

/// `value` as a capital letter, as `\Alph` writes it; as digits past `Z`,
/// where LaTeX stops.
fn letter(value: i64) -> String {
    match u8::try_from(value) {
        Ok(value @ 1..=26) => char::from(b'A' + value - 1).to_string(),
        _ => value.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::super::read;
    use super::*;
    use crate::converter::document::native::ast::{Block, Inline};

    fn text(s: &str) -> Inline {
        Inline::Text(s.into())
    }

    fn strong(s: &str) -> Inline {
        Inline::Strong(vec![text(s)])
    }

    fn para(inlines: &[Inline]) -> Block {
        Block::Paragraph(inlines.to_vec())
    }

    fn heading(level: u8, s: &str) -> Block {
        Block::Heading {
            level,
            content: vec![text(s)],
        }
    }

    /// Their title and number, in bold, their note, and their text, as
    /// LaTeX numbers them: the book of #175's problems are read as
    /// `\problem` alone, with no `\begin`.
    #[test]
    fn theorems_keep_their_titles_and_numbers() {
        let source = "\\documentclass{book}
\\newtheorem{theorem}{Theorem}[section]
\\newtheorem{problem}[theorem]{Problem}
\\newtheorem{lemma}{Lemma}[chapter]
\\newtheorem*{remark}{Remark}
\\newtheorem{question}{Question}
\\begin{document}
\\chapter{One}
\\section{S}
\\begin{theorem}[Fermat] Body \\emph{one}.\\end{theorem}
\\problem Command form

Text after.
\\begin{lemma}L\\end{lemma}
\\begin{remark}R\\end{remark}
\\begin{question}Q\\end{question}
\\chapter*{Unnumbered}
\\section{T}
\\begin{problem}P\\end{problem}
\\end{document}";
        let (doc, warnings) = read(source);
        assert!(warnings.is_empty(), "{warnings:?}");
        assert_eq!(
            doc.blocks,
            [
                heading(1, "One"),
                heading(2, "S"),
                para(&[
                    strong("Theorem 1.1.1"),
                    text(" (Fermat). Body "),
                    Inline::Emph(vec![text("one")]),
                    text("."),
                ]),
                para(&[strong("Problem 1.1.2"), text(". Command form")]),
                para(&[text("Text after.")]),
                para(&[strong("Lemma 1.1"), text(". L")]),
                para(&[strong("Remark"), text(". R")]),
                para(&[strong("Question 1"), text(". Q")]),
                heading(1, "Unnumbered"),
                heading(2, "T"),
                para(&[strong("Problem 1.2.1"), text(". P")]),
            ]
        );
    }

    /// An empty line after a head, before anything shown, is no
    /// paragraph's end, as LaTeX holds the head for the text after it; one
    /// after its text is, and a block after it is one of its own.
    #[test]
    fn a_head_is_held_for_its_text() {
        let source = "\\newtheorem{problem}{Problem}
\\begin{problem}

Body
\\end{problem}
\\begin{problem}\\label{p}

Body

More
\\end{problem}
\\begin{problem}
\\begin{itemize}\\item A\\end{itemize}
\\end{problem}";
        let blocks = read(source).0.blocks;
        assert_eq!(
            blocks[..4],
            [
                para(&[strong("Problem 1"), text(". Body")]),
                para(&[strong("Problem 2"), text(". Body")]),
                para(&[text("More")]),
                para(&[strong("Problem 3"), text(".")]),
            ]
        );
        assert!(matches!(blocks[4..], [Block::List(_)]), "{blocks:?}");
    }

    #[test]
    fn counters_are_set_and_lettered_in_appendices() {
        let source = "\\documentclass{article}
\\newtheorem{theorem}{Theorem}[section]
\\begin{document}
\\section{A}
\\section*{B}
\\begin{theorem}x\\end{theorem}
\\setcounter{theorem}{4}
\\begin{theorem}y\\end{theorem}
\\appendix
\\section{C}
\\begin{theorem}z\\end{theorem}
\\end{document}";
        let heads: Vec<Inline> = read(source)
            .0
            .blocks
            .into_iter()
            .filter_map(|block| match block {
                Block::Paragraph(inlines) => inlines.into_iter().next(),
                _ => None,
            })
            .collect();
        assert_eq!(
            heads,
            [
                strong("Theorem 1.1"),
                strong("Theorem 1.5"),
                strong("Theorem A.1")
            ]
        );
    }

    /// Defining shows nothing, in the body too. A theorem defined again,
    /// or named as a counter already, is refused, as LaTeX refuses it.
    #[test]
    fn theorem_definitions_show_nothing() {
        let source = "\\newtheorem{problem}{Problem}\\theoremstyle{definition}
\\newtheoremstyle{s}{}{}{}{}{}{}{}{}\\swapnumbers
\\newtheorem{problem}{Other}\\newtheorem{section}{S}A\\problem B\\section{C}";
        let (doc, warnings) = read(source);
        assert!(warnings.is_empty(), "{warnings:?}");
        assert_eq!(
            doc.blocks,
            [
                para(&[text("A")]),
                para(&[strong("Problem 1"), text(". B")]),
                heading(1, "C"),
            ]
        );
    }

    #[test]
    fn theorems_are_numbered_within_their_counters() {
        let mut counters = Counters {
            chapters: true,
            ..Counters::default()
        };
        counters.define("theorem", Some("section"));
        counters.define("lemma", Some("chapter"));
        counters.define("question", None);
        counters.step("chapter");
        counters.step("section");
        counters.step("theorem");
        counters.step("theorem");
        counters.step("lemma");
        counters.step("question");
        assert_eq!(counters.the("theorem"), "1.1.2");
        assert_eq!(counters.the("lemma"), "1.1");
        assert_eq!(counters.the("question"), "1");
        // A chapter sets back its sections, and so what's within those.
        counters.step("chapter");
        counters.step("theorem");
        counters.step("lemma");
        counters.step("question");
        assert_eq!(counters.the("theorem"), "2.0.1");
        assert_eq!(counters.the("lemma"), "2.1");
        assert_eq!(counters.the("question"), "2");
    }

    #[test]
    fn articles_number_sections_alone() {
        let mut counters = Counters::default();
        counters.define("theorem", Some("section"));
        counters.step("section");
        counters.step("subsection");
        counters.step("theorem");
        assert_eq!(counters.the("theorem"), "1.1");
        assert_eq!(counters.the("subsection"), "1.1");
        // A chapter, read, is one the class has.
        counters.step("chapter");
        counters.step("section");
        counters.step("theorem");
        assert_eq!(counters.the("theorem"), "1.1.1");
    }

    #[test]
    fn appendices_are_lettered() {
        let mut book = Counters {
            chapters: true,
            ..Counters::default()
        };
        book.define("theorem", Some("chapter"));
        book.step("chapter");
        book.step("chapter");
        book.appendix();
        book.step("chapter");
        book.step("theorem");
        assert_eq!(book.the("theorem"), "A.1");
        let mut article = Counters::default();
        article.define("theorem", Some("section"));
        article.step("section");
        article.appendix();
        article.step("section");
        article.step("section");
        article.step("theorem");
        assert_eq!(article.the("theorem"), "B.1");
        assert_eq!(letter(27), "27");
    }

    #[test]
    fn parts_are_in_roman_numerals() {
        let mut counters = Counters::default();
        for _ in 0..14 {
            counters.step("part");
        }
        assert_eq!(counters.the("part"), "XIV");
        assert_eq!(roman(1994), "MCMXCIV");
        assert_eq!(roman(0), "0");
    }

    #[test]
    fn counters_are_within_those_defined_before_them() {
        let mut counters = Counters::default();
        // Within one not defined, or itself, it's within none.
        counters.define("a", Some("b"));
        counters.define("b", Some("a"));
        counters.define("c", Some("c"));
        counters.step("a");
        counters.step("b");
        counters.step("c");
        assert_eq!(counters.the("a"), "1");
        assert_eq!(counters.the("b"), "1.1");
        assert_eq!(counters.the("c"), "1");
        // Defined again, it's as it was.
        counters.define("a", Some("section"));
        counters.step("section");
        assert_eq!(counters.the("a"), "1");
        assert!(counters.set("a", 7));
        assert!(!counters.set("page", 1));
        assert_eq!(counters.the("a"), "7");
    }
}

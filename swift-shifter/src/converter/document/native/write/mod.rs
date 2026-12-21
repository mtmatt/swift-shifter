pub mod docx;
pub mod epub;
pub mod html;
pub mod latex;
mod latex_math;
pub mod markdown;
pub mod odt;
pub mod plain;
pub mod rtf;
pub mod typst;
pub(crate) mod xhtml;

use std::borrow::Cow;
use std::collections::{HashMap, HashSet, VecDeque};

use crate::converter::document::native::ast::{
    Block, Document, Inline, NoteOn, RawFormat, inline_text,
};
use crate::converter::document::native::read;

/// Footnote numbers, 1, 2, … as typst numbers them: each note where its
/// first reference is met, and the notes referenced inside it right after
/// it, before the next reference outside (`A#footnote[B#footnote[C]]
/// D#footnote[E]` numbers B, C, E 1, 2, 3).
pub(crate) struct Footnotes {
    numbers: HashMap<String, usize>,
}

impl Footnotes {
    /// The numbering, and each numbered note's body (body `i` is note `i + 1`).
    /// Definitions nobody references are dropped, like pandoc does.
    pub fn collect(doc: &Document) -> (Self, Vec<Vec<Block>>) {
        let mut definitions: HashMap<String, Vec<Block>> = HashMap::new();
        collect_definitions(&doc.blocks, &mut definitions);

        let mut numbers = HashMap::new();
        let mut bodies: Vec<Vec<Block>> = Vec::new();
        let mut refs = Vec::new();
        collect_refs(&doc.blocks, &mut refs);
        // The references still to number, by the text they're in: the main
        // text's, then each note's being numbered, inside the one before.
        // A stack rather than recursion, so a long chain of notes inside
        // notes can't run out of it.
        let mut pending = vec![refs.into_iter()];
        while let Some(refs) = pending.last_mut() {
            let Some(label) = refs.next() else {
                pending.pop();
                continue;
            };
            if numbers.contains_key(&label) {
                continue;
            }
            if let Some(body) = definitions.remove(&label) {
                numbers.insert(label, bodies.len() + 1);
                let mut inside = Vec::new();
                collect_refs(&body, &mut inside);
                bodies.push(body);
                pending.push(inside.into_iter());
            }
        }
        (Footnotes { numbers }, bodies)
    }

    /// The display number of a reference, or `None` for a reference with no
    /// definition (writers render it as literal text).
    pub fn number(&self, label: &str) -> Option<usize> {
        self.numbers.get(label).copied()
    }
}

fn collect_definitions(blocks: &[Block], out: &mut HashMap<String, Vec<Block>>) {
    for block in blocks {
        if let Block::FootnoteDefinition { label, content } = block {
            out.entry(label.clone()).or_insert_with(|| content.clone());
        }
        for_each_child_blocks(block, |children| collect_definitions(children, out));
    }
}

/// References in `blocks`, in reading order, skipping footnote definitions
/// (their references are collected when the note itself is numbered).
fn collect_refs(blocks: &[Block], out: &mut Vec<String>) {
    for block in blocks {
        if matches!(block, Block::FootnoteDefinition { .. }) {
            continue;
        }
        for_each_inlines(block, &mut |inlines| collect_inline_refs(inlines, out));
        for_each_child_blocks(block, |children| collect_refs(children, out));
    }
}

fn collect_inline_refs(inlines: &[Inline], out: &mut Vec<String>) {
    for inline in inlines {
        match inline {
            Inline::FootnoteRef(label) => out.push(label.clone()),
            Inline::Emph(c)
            | Inline::Strong(c)
            | Inline::Strikethrough(c)
            | Inline::Superscript(c)
            | Inline::Subscript(c)
            | Inline::Link { content: c, .. } => collect_inline_refs(c, out),
            _ => {}
        }
    }
}

/// The bodies of the notes on `on`, the title or an author (see
/// [`Meta::notes`](crate::converter::document::native::ast::Meta::notes)),
/// for a writer that marks them where it shows the title and the authors.
pub(crate) fn meta_notes(doc: &Document, on: NoteOn) -> Vec<&[Block]> {
    doc.meta
        .notes
        .iter()
        .filter(|note| note.on == on)
        .filter_map(|note| {
            doc.blocks.iter().find_map(|block| match block {
                Block::FootnoteDefinition { label, content } if *label == note.label => {
                    Some(content.as_slice())
                }
                _ => None,
            })
        })
        .collect()
}

/// Whether a title block can mark `doc`'s notes on its title and authors
/// (see [`meta_notes`]): none of them refers to a note, which only the
/// body's notes number.
pub(crate) fn meta_notes_markable(doc: &Document) -> bool {
    let on_meta = |label: &String| doc.meta.notes.iter().any(|note| note.label == *label);
    doc.blocks.iter().all(|block| match block {
        Block::FootnoteDefinition { label, content } if on_meta(label) => {
            let mut refs = Vec::new();
            collect_refs(content, &mut refs);
            refs.is_empty()
        }
        _ => true,
    })
}

/// The bodies of all of `doc`'s notes on its title and authors (see
/// [`meta_notes`]).
pub(crate) fn all_meta_notes(doc: &Document) -> Vec<Vec<Block>> {
    let mut on = vec![NoteOn::Title];
    on.extend((0..doc.meta.authors.len()).map(NoteOn::Author));
    on.into_iter()
        .flat_map(|on| meta_notes(doc, on))
        .map(<[Block]>::to_vec)
        .collect()
}

/// `doc` with its notes on its title and authors referred to from a new
/// first paragraph that names the title or author each is on, so that a
/// writer whose title block doesn't mark them (see [`meta_notes`]) numbers
/// them as the body's notes; `doc` as it is where it has none.
pub(crate) fn meta_notes_in_text(doc: &Document) -> Cow<'_, Document> {
    if doc.meta.notes.is_empty() {
        return Cow::Borrowed(doc);
    }
    let mut named = Vec::new();
    let mut last = None;
    for note in &doc.meta.notes {
        if last != Some(note.on) {
            let name = match note.on {
                NoteOn::Title => doc.meta.title.clone(),
                NoteOn::Author(i) => doc.meta.authors.get(i).cloned(),
            };
            if !named.is_empty() {
                named.push(Inline::Text(", ".to_string()));
            }
            named.extend(name.map(Inline::Text));
            last = Some(note.on);
        }
        named.push(Inline::FootnoteRef(note.label.clone()));
    }
    // After a heading the body opens with that's the title, which writers
    // take for their title.
    let opens_with_title = matches!(
        doc.blocks.first(),
        Some(Block::Heading { content, .. })
            if Some(inline_text(content).as_str()) == doc.meta.title.as_deref()
    );
    let mut doc = doc.clone();
    doc.blocks
        .insert(usize::from(opens_with_title), Block::Paragraph(named));
    // They're the body's notes now, for no title block to mark.
    doc.meta.notes.clear();
    Cow::Owned(doc)
}

/// Calls `f` with each run of inlines held directly by `block`.
fn for_each_inlines(block: &Block, f: &mut dyn FnMut(&[Inline])) {
    match block {
        Block::Heading { content, .. } | Block::Paragraph(content) => f(content),
        Block::Table(table) => table
            .header
            .iter()
            .chain(table.rows.iter().flatten())
            .for_each(|cell| f(cell)),
        _ => {}
    }
}

/// Calls `f` with each list of child blocks held by `block`. Every kind of
/// block is listed, so a new kind of container doesn't compile until it's
/// entered here too.
fn for_each_child_blocks(block: &Block, mut f: impl FnMut(&[Block])) {
    match block {
        Block::Quote(children)
        | Block::FootnoteDefinition {
            content: children, ..
        } => f(children),
        Block::List(list) => list.items.iter().for_each(|item| f(&item.content)),
        Block::Heading { .. }
        | Block::Paragraph(_)
        | Block::Code { .. }
        | Block::Math(_)
        | Block::Table(_)
        | Block::ThematicBreak
        | Block::Raw { .. } => {}
    }
}

/// Rendering of block sequences, shared by the text writers.
pub(crate) trait BlockWriter {
    /// A block's text, or `None` for blocks written elsewhere (footnotes).
    fn block(&self, block: &Block) -> Option<String>;

    fn blocks(&self, blocks: &[Block]) -> String {
        self.blocks_joined(blocks, "\n\n")
    }

    /// Blocks separated by `sep`: a blank line normally, a single newline
    /// inside a tight list item (so a nested list doesn't make it loose).
    fn blocks_joined(&self, blocks: &[Block], sep: &str) -> String {
        blocks
            .iter()
            .filter_map(|b| self.block(b))
            .collect::<Vec<_>>()
            .join(sep)
    }
}

/// TeX `tex` as pulldown-latex and mitex can render it. Neither takes
/// `aligned`'s optional position, so the `[b]` the Typst reader gives rows
/// in text, which LaTeX sets with their last on the baseline, would show as
/// text; it's left out. Nor do they take `\tag*`, which the reader ends a
/// numbered equation with: its number follows the equation instead.
pub(crate) fn renderable_tex(tex: &str) -> String {
    let tex = tex.replace("\\begin{aligned}[b]", "\\begin{aligned}");
    if let Some((math, tag)) = tex.rsplit_once(" \\tag*{")
        && let Some(number) = tag.strip_suffix('}')
        // Text, its braces escaped, as the reader writes it.
        && !number.replace("\\{", "").replace("\\}", "").contains(['{', '}'])
    {
        // `\text` would show escapes as they are, so a number with them
        // is math, where they mean their characters.
        return if number.contains('\\') {
            format!("{math} \\qquad {number}")
        } else {
            format!("{math} \\qquad \\text{{{number}}}")
        };
    }
    tex
}

/// The id of raw HTML that's nothing but an empty anchor (see
/// [`read::html::empty_anchor_id`]).
pub(crate) fn lone_anchor(html: &str) -> Option<String> {
    read::html::empty_anchor_id(html)
}

/// The id of the empty anchor `inlines` start with: Markdown gives one as
/// two raw tags, `<a id="…">` then `</a>`.
pub(crate) fn inline_anchor(inlines: &[Inline]) -> Option<String> {
    match inlines {
        [
            Inline::Raw {
                format: RawFormat::Html,
                text: open,
            },
            Inline::Raw {
                format: RawFormat::Html,
                text: close,
            },
            ..,
        ] if close.trim().eq_ignore_ascii_case("</a>") => lone_anchor(&format!("{open}</a>")),
        _ => None,
    }
}

/// Calls `f` with the id of each empty anchor (see [`lone_anchor`] and
/// [`inline_anchor`]) in the main text `blocks`, outside their footnote
/// definitions, and in the `note_bodies` from [`Footnotes::collect`]: those
/// a writer writes.
pub(crate) fn for_each_anchor(
    blocks: &[Block],
    note_bodies: &[Vec<Block>],
    f: &mut dyn FnMut(String),
) {
    fn walk_inlines(inlines: &[Inline], f: &mut dyn FnMut(String)) {
        for (i, inline) in inlines.iter().enumerate() {
            match inline {
                Inline::Emph(c)
                | Inline::Strong(c)
                | Inline::Strikethrough(c)
                | Inline::Superscript(c)
                | Inline::Subscript(c)
                | Inline::Link { content: c, .. } => walk_inlines(c, f),
                _ => inline_anchor(&inlines[i..]).into_iter().for_each(&mut *f),
            }
        }
    }
    fn walk(blocks: &[Block], f: &mut dyn FnMut(String)) {
        for block in blocks {
            match block {
                Block::Raw {
                    format: RawFormat::Html,
                    text,
                } => lone_anchor(text).into_iter().for_each(&mut *f),
                Block::FootnoteDefinition { .. } => {}
                other => {
                    for_each_inlines(other, &mut |inlines| walk_inlines(inlines, f));
                    for_each_child_blocks(other, |children| walk(children, f));
                }
            }
        }
    }
    walk(blocks, f);
    note_bodies.iter().for_each(|body| walk(body, f));
}

/// How many raw HTML elements of `doc` the plain, Typst and LaTeX writers
/// show only the text of. A raw block is read as HTML first, and only what
/// that leaves raw counts (an `<h2>` is a heading). In text, each tag that
/// opens an element counts (Markdown gives `<kbd>`, `Ctrl` and `</kbd>`
/// apart), except an empty anchor's, which shows nothing. Those in notes
/// count where the note is written.
pub(crate) fn raw_html_elements(doc: &Document) -> usize {
    fn in_text(inlines: &[Inline]) -> usize {
        let mut count = 0;
        for (i, inline) in inlines.iter().enumerate() {
            count += match inline {
                Inline::Raw { text, .. } if !text.trim_start().starts_with("</") => {
                    usize::from(inline_anchor(&inlines[i..]).is_none())
                }
                Inline::Emph(c)
                | Inline::Strong(c)
                | Inline::Strikethrough(c)
                | Inline::Superscript(c)
                | Inline::Subscript(c)
                | Inline::Link { content: c, .. } => in_text(c),
                _ => 0,
            };
        }
        count
    }
    /// `parsed`: whether `blocks` are what a raw block was read as, whose
    /// raw blocks the writers show the text of rather than read again.
    fn walk(blocks: &[Block], parsed: bool) -> usize {
        let mut count = 0;
        for block in blocks {
            match block {
                Block::Raw { text, .. } if !parsed => {
                    count += walk(&read::html::read_fragment(text), true);
                }
                Block::Raw { .. } => count += 1,
                Block::FootnoteDefinition { .. } => {}
                other => {
                    for_each_inlines(other, &mut |inlines| count += in_text(inlines));
                    for_each_child_blocks(other, |children| count += walk(children, parsed));
                }
            }
        }
        count
    }
    // The notes on the title and authors are written as well, wherever.
    let doc = &*meta_notes_in_text(doc);
    let (_, note_bodies) = Footnotes::collect(doc);
    walk(&doc.blocks, false)
        + note_bodies
            .iter()
            .map(|body| walk(body, false))
            .sum::<usize>()
}

/// Indent every line after the first (list items, footnote bodies).
pub(crate) fn indent_rest(text: &str, indent: &str) -> String {
    let mut lines = text.lines();
    let mut out = lines.next().unwrap_or("").to_string();
    for line in lines {
        out.push('\n');
        if !line.is_empty() {
            out.push_str(indent);
            out.push_str(line);
        }
    }
    out
}

/// Unique, URL-friendly heading ids: lowercase letters and digits (any
/// script, so CJK headings keep their text), words joined by `-`.
#[derive(Default)]
pub(crate) struct HeadingIds {
    used: HashSet<String>,
}

impl HeadingIds {
    pub fn next(&mut self, content: &[Inline]) -> String {
        let mut slug = String::new();
        for c in inline_text(content).trim().chars() {
            if c.is_alphanumeric() {
                slug.extend(c.to_lowercase());
            } else if (c.is_whitespace() || c == '-' || c == '_') && !slug.ends_with('-') {
                slug.push('-');
            }
        }
        let slug = slug.trim_matches('-');
        let base = if slug.is_empty() { "section" } else { slug };
        let mut id = base.to_string();
        let mut n = 1;
        while !self.used.insert(id.clone()) {
            id = format!("{base}-{n}");
            n += 1;
        }
        id
    }
}

/// Every heading's id, given out in one order whichever writer writes it
/// and wherever that writer puts the notes: the main text's headings in
/// reading order, then each numbered note's (see [`Footnotes`]), note by
/// note. That's the order a Markdown renderer meets them in, since notes
/// come last there, so links a reader points at these ids (see
/// [`for_each_heading`]) reach their heading in every output.
pub(crate) struct DocumentIds {
    /// Ids not handed out yet, in order, by part: index 0 is the main
    /// text, `n` note `n`.
    parts: Vec<VecDeque<String>>,
    /// Gives ids to headings outside every part (those a writer makes from
    /// raw HTML), unique among all.
    slugs: HeadingIds,
}

impl DocumentIds {
    /// The ids for the main text `blocks` and the numbered `note_bodies`.
    pub fn new(blocks: &[Block], note_bodies: &[Vec<Block>]) -> Self {
        let mut slugs = HeadingIds::default();
        let mut parts = vec![VecDeque::new(); note_bodies.len() + 1];
        for_each_heading(blocks, note_bodies, &mut |part, content| {
            parts[part].push_back(slugs.next(content));
        });
        DocumentIds { parts, slugs }
    }

    /// The id of the next heading in `part` (0 for the main text, `n` for
    /// note `n`). Headings must be asked for in their part's reading order,
    /// as [`for_each_heading`] meets them: the ids were made from their
    /// content beforehand, and are handed out in turn. `content` makes one
    /// only for a heading past those, which a writer walking that way
    /// never asks for.
    pub fn next(&mut self, part: usize, content: &[Inline]) -> String {
        match self.parts.get_mut(part).and_then(VecDeque::pop_front) {
            Some(id) => id,
            None => self.slugs.next(content),
        }
    }

    /// An id for a heading that's in no part, such as one a writer reads
    /// out of raw HTML.
    pub fn extra(&mut self, content: &[Inline]) -> String {
        self.slugs.next(content)
    }
}

/// Calls `f` with each heading's part (see [`DocumentIds::next`]) and
/// content, in the order [`DocumentIds`] gives out ids: the main text
/// `blocks`, outside their footnote definitions, then each of the
/// `note_bodies` from [`Footnotes::collect`].
pub(crate) fn for_each_heading(
    blocks: &[Block],
    note_bodies: &[Vec<Block>],
    f: &mut dyn FnMut(usize, &[Inline]),
) {
    fn walk(blocks: &[Block], part: usize, f: &mut dyn FnMut(usize, &[Inline])) {
        for block in blocks {
            match block {
                Block::Heading { content, .. } => f(part, content),
                Block::FootnoteDefinition { .. } => {}
                other => for_each_child_blocks(other, |children| walk(children, part, f)),
            }
        }
    }
    walk(blocks, 0, f);
    for (i, body) in note_bodies.iter().enumerate() {
        walk(body, i + 1, f);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::converter::document::native::ast::{MetaNote, RawFormat};
    use crate::converter::document::native::read::markdown;

    /// A document titled `T` by `A` and `B`, with a note on its title, `On
    /// T`, and one on `A`, `On A`, and a body, `Body`.
    pub(crate) fn noted() -> Document {
        let text = |text: &str| Block::Paragraph(vec![Inline::Text(text.into())]);
        let note = |label: &str, body: &str| Block::FootnoteDefinition {
            label: label.into(),
            content: vec![text(body)],
        };
        let mut doc = Document {
            blocks: vec![text("Body"), note("t", "On T"), note("a", "On A")],
            ..Document::default()
        };
        doc.meta.title = Some("T".into());
        doc.meta.authors = vec!["A".into(), "B".into()];
        doc.meta.notes = vec![
            MetaNote {
                on: NoteOn::Title,
                label: "t".into(),
            },
            MetaNote {
                on: NoteOn::Author(0),
                label: "a".into(),
            },
        ];
        doc
    }

    #[test]
    fn meta_notes_are_referred_to_from_the_text_or_found() {
        let doc = noted();
        let in_text = meta_notes_in_text(&doc);
        assert_eq!(
            in_text.blocks[0],
            Block::Paragraph(vec![
                Inline::Text("T".into()),
                Inline::FootnoteRef("t".into()),
                Inline::Text(", ".into()),
                Inline::Text("A".into()),
                Inline::FootnoteRef("a".into()),
            ])
        );
        assert_eq!(in_text.blocks[1..], doc.blocks[..]);
        // They're the body's now, for no title block to mark.
        assert!(in_text.meta.notes.is_empty());
        assert!(meta_notes_markable(&doc));
        let (_, bodies) = Footnotes::collect(&in_text);
        assert_eq!(bodies.len(), 2);
        // A writer marking them finds them, and nothing else refers to them.
        let on_a = meta_notes(&doc, NoteOn::Author(0));
        assert_eq!(
            on_a,
            [&[Block::Paragraph(vec![Inline::Text("On A".into())])][..]]
        );
        assert!(meta_notes(&doc, NoteOn::Author(1)).is_empty());
        assert!(Footnotes::collect(&doc).1.is_empty());
        // What they lose is counted, as they're written.
        let mut kbd = doc.clone();
        kbd.blocks[2] = Block::FootnoteDefinition {
            label: "a".into(),
            content: vec![Block::Paragraph(vec![
                Inline::Raw {
                    format: RawFormat::Html,
                    text: "<kbd>".into(),
                },
                Inline::Text("Ctrl".into()),
                Inline::Raw {
                    format: RawFormat::Html,
                    text: "</kbd>".into(),
                },
            ])],
        };
        assert_eq!(raw_html_elements(&kbd), 1);
        // None, none referred to.
        let plain = markdown::read("Body\n");
        assert!(matches!(meta_notes_in_text(&plain), Cow::Borrowed(_)));
    }

    #[test]
    fn footnotes_number_in_reference_order() {
        let doc = markdown::read(
            "B[^b] then A[^a] and B again[^b] and missing[^x].\n\n[^a]: A.\n[^b]: B.\n",
        );
        let (notes, bodies) = Footnotes::collect(&doc);
        assert_eq!(notes.number("b"), Some(1));
        assert_eq!(notes.number("a"), Some(2));
        assert_eq!(notes.number("x"), None);
        assert_eq!(bodies.len(), 2);
    }

    /// Regression for #75: typst numbers the notes inside a note right
    /// after it.
    #[test]
    fn notes_referenced_inside_notes_number_right_after_them() {
        // a's body refers to c, b's to d; definitions appear as b, a, c, d.
        let doc = markdown::read(
            "Refs[^a][^b].\n\n[^b]: B[^d].\n\n[^a]: A[^c].\n\n[^c]: C.\n\n[^d]: D.\n",
        );
        let (notes, bodies) = Footnotes::collect(&doc);
        let order: Vec<_> = ["a", "c", "b", "d"]
            .iter()
            .map(|l| notes.number(l))
            .collect();
        assert_eq!(order, [Some(1), Some(2), Some(3), Some(4)]);
        assert_eq!(bodies.len(), 4);
    }

    #[test]
    fn every_writer_gives_heading_ids_in_one_order() {
        let text = |s: &str| Inline::Text(s.into());
        let same = || Block::Heading {
            level: 1,
            content: vec![text("Same")],
        };
        let note = |label: &str, content: Vec<Block>| Block::FootnoteDefinition {
            label: label.into(),
            content,
        };
        // Note a holds note c; LaTeX writes c's heading and a raw HTML one
        // before the text's, but the text's heading still gets `same`.
        let doc = Document {
            meta: Default::default(),
            blocks: vec![
                Block::Paragraph(vec![
                    text("A"),
                    Inline::FootnoteRef("a".into()),
                    text(" B"),
                    Inline::FootnoteRef("b".into()),
                ]),
                Block::Raw {
                    format: RawFormat::Html,
                    text: "<h2>Same</h2>".into(),
                },
                same(),
                note("b", vec![same()]),
                note(
                    "a",
                    vec![Block::Paragraph(vec![Inline::FootnoteRef("c".into())])],
                ),
                note("c", vec![same()]),
                note("unreferenced", vec![same()]),
            ],
        };
        let (_, bodies) = Footnotes::collect(&doc);
        let mut parts = Vec::new();
        for_each_heading(&doc.blocks, &bodies, &mut |part, _| parts.push(part));
        assert_eq!(parts, [0, 2, 3], "notes a, c, b are 1, 2, 3");

        let html = html::write(&doc);
        for expected in [
            "<h1 id=\"same\">Same</h1>",
            "<li id=\"fn-2\">\n<h1 id=\"same-1\">",
            "<li id=\"fn-3\">\n<h1 id=\"same-2\">",
        ] {
            assert!(html.contains(expected), "missing {expected:?} in\n{html}");
        }
        let tex = latex::write(&doc);
        let section = "\\section[Same]{\\texorpdfstring{Same}{Same}}";
        for expected in [
            // Note c is inside note a, whose text LaTeX sets it after.
            format!(
                "\\footnotetext[2]{{\\phantomsection\\label{{fn:2}}{section}\\label{{same-1}}}}"
            ),
            format!("\\footnote{{\\label{{fn:3}}{section}\\label{{same-2}}}}"),
            "\\subsection[Same]{\\texorpdfstring{Same}{Same}}\\label{same-3}".to_string(),
            format!("\n{section}\\label{{same}}\n"),
        ] {
            assert!(tex.contains(&expected), "missing {expected:?} in\n{tex}");
        }
    }

    #[test]
    fn heading_ids_are_unique_and_keep_cjk() {
        let mut ids = HeadingIds::default();
        let text = |s: &str| vec![Inline::Text(s.into())];
        assert_eq!(ids.next(&text("Hello, World!")), "hello-world");
        assert_eq!(ids.next(&text("Hello world")), "hello-world-1");
        assert_eq!(ids.next(&text("中文 標題")), "中文-標題");
        assert_eq!(ids.next(&text("!!!")), "section");
    }
}

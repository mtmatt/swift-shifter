//! [`Document`] → DOCX: WordprocessingML written directly and zipped, as
//! the EPUB writer packages its book. Text takes Word's built-in styles
//! (see `package.rs`), each list a numbering of its own, notes are Word's
//! footnotes, math is Office Math (see `omml.rs`), and images are packaged
//! at their size (see `images.rs`).

mod images;
mod omml;
mod package;

use std::borrow::Cow;
use std::collections::{HashMap, HashSet};
use std::path::Path;

use pulldown_latex::config::DisplayMode;
use sha2::{Digest, Sha256};

use super::html::math as mathml;
use super::{
    DocumentIds, Footnotes, inline_anchor, lone_anchor, meta_notes, meta_notes_in_text,
    meta_notes_markable,
};
use crate::converter::document::native::ast::{
    Align, Block, Document, Inline, List, NoteOn, Table, inline_text,
};
use crate::converter::document::native::{Warning, percent_decode, read, typst};
use images::{Media, Unpackaged};
use package::{LIST_HANG, LIST_INDENT, NAMESPACES, Paper, RelKind, Rels, XML_DECLARATION};

/// Render `doc` as DOCX, its images read from `base_dir`. Also returns
/// what the file couldn't hold.
pub fn write(doc: &Document, base_dir: &Path) -> Result<(Vec<u8>, Vec<Warning>), String> {
    let opens_with_title = matches!(
        doc.blocks.first(),
        Some(Block::Heading { content, .. })
            if Some(inline_text(content).as_str()) == doc.meta.title.as_deref()
    );
    let shows_title = !opens_with_title
        && doc
            .meta
            .title
            .as_deref()
            .is_some_and(|t| !t.trim().is_empty());
    // The notes on the title and the authors are marked in the title
    // block, unless it shows no title, or they refer to notes, which only
    // the body's notes number.
    let doc = &*if shows_title && meta_notes_markable(doc) {
        Cow::Borrowed(doc)
    } else {
        meta_notes_in_text(doc)
    };
    let lang = doc.effective_lang();
    let mut w = Writer::new(doc, base_dir, Paper::named(typst::default_paper()));
    let top = Ctx::default();
    // A title the text opens with is its first heading, with the rest of
    // the title block after it.
    let (opening, rest) = doc.blocks.split_at(usize::from(opens_with_title));
    let mut body = w.blocks(opening, top);
    body.push_str(&w.title_block(doc, shows_title));
    body.push_str(&w.blocks(rest, top));
    body.push_str(&w.leftover_bookmarks(top));
    end_after_table(&mut body);
    if body.is_empty() {
        // Word wants a paragraph to put the cursor in.
        body.push_str("<w:p/>");
    }
    let document = format!(
        "{XML_DECLARATION}<w:document {NAMESPACES}><w:body>{body}{}</w:body></w:document>",
        w.paper.section()
    );

    let mut files = vec![
        ("[Content_Types].xml".to_string(), package::content_types()),
        ("_rels/.rels".into(), package::package_rels()),
        (
            "docProps/core.xml".into(),
            package::core_properties(&doc.meta, lang.as_deref()),
        ),
        ("docProps/app.xml".into(), package::app_properties()),
        ("word/document.xml".into(), document),
        (
            "word/_rels/document.xml.rels".into(),
            w.document_rels.xml(package::DOCUMENT_RELS),
        ),
        ("word/styles.xml".into(), package::styles(lang.as_deref())),
        ("word/numbering.xml".into(), package::numbering(&w.lists)),
        (
            "word/footnotes.xml".into(),
            package::footnotes(&w.footnotes),
        ),
        (
            "word/_rels/footnotes.xml.rels".into(),
            w.footnote_rels.xml(&[]),
        ),
        ("word/settings.xml".into(), package::settings()),
    ]
    .into_iter()
    .map(|(name, xml)| (name, xml.into_bytes()))
    .collect::<Vec<_>>();
    for file in w.media.files {
        files.push((format!("word/{}", file.name), file.data));
    }
    Ok((package::zip(&files)?, w.lost.warnings()))
}

/// The paragraph styles of headings, level 1 first.
const HEADINGS: [&str; 6] = [
    "Heading1", "Heading2", "Heading3", "Heading4", "Heading5", "Heading6",
];

/// How far a block quote is indented, in twips.
const QUOTE_INDENT: u32 = 720;

/// A note's mark at the start of its text: Word's number for it, then a
/// space.
const NOTE_MARK: &str = "<w:r><w:rPr><w:rStyle w:val=\"FootnoteReference\"/></w:rPr><w:footnoteRef/></w:r>\
<w:r><w:t xml:space=\"preserve\"> </w:t></w:r>";

/// Where blocks are written.
#[derive(Clone, Copy, Default)]
struct Ctx {
    /// The left edge of their column, in twips.
    indent: u32,
    /// How many lists they're in.
    lists: u8,
    quote: bool,
    note: bool,
    /// In a tight list's item, whose paragraphs have no space between them.
    tight: bool,
    /// The width of the table cell they're in, in twips.
    cell: Option<u32>,
}

impl Ctx {
    /// The style of a paragraph here, unless the block has its own.
    fn style(self) -> Option<&'static str> {
        if self.note {
            Some("FootnoteText")
        } else if self.quote {
            Some("Quote")
        } else if self.tight {
            Some("Compact")
        } else {
            None
        }
    }
}

/// A paragraph's own properties.
#[derive(Clone, Copy, Default)]
struct Props {
    style: Option<&'static str>,
    /// Its alignment (`left`, `center`, `right`), in a table's cell.
    jc: Option<&'static str>,
    /// A rule under it, for a thematic break.
    rule: bool,
}

impl Props {
    fn styled(style: &'static str) -> Self {
        Props {
            style: Some(style),
            ..Props::default()
        }
    }
}

/// What the next paragraph written opens with.
#[derive(Default)]
struct Pending {
    /// The list item it starts.
    item: Option<ItemMark>,
    /// Runs it starts with: a note's mark.
    lead: Option<String>,
    /// Anchors it carries, which links can point to.
    bookmarks: Vec<String>,
}

#[derive(Clone, Copy)]
struct ItemMark {
    /// The list's numbering in `numbering.xml`.
    num: usize,
    level: u8,
    /// `Some(done)` for a task-list item, shown as a box before its text.
    task: Option<bool>,
}

/// Run formatting.
#[derive(Clone, Copy, Default)]
struct Fmt {
    bold: bool,
    italic: bool,
    strike: bool,
    script: Option<Script>,
    code: bool,
    link: bool,
}

#[derive(Clone, Copy)]
enum Script {
    Super,
    Sub,
}

impl Fmt {
    /// The `<w:rPr>` of a run so formatted, or nothing.
    fn properties(self) -> String {
        let mut p = String::new();
        if self.code {
            p.push_str("<w:rStyle w:val=\"VerbatimChar\"/>");
        } else if self.link {
            p.push_str("<w:rStyle w:val=\"Hyperlink\"/>");
        }
        if self.bold {
            p.push_str("<w:b/><w:bCs/>");
        }
        if self.italic {
            p.push_str("<w:i/><w:iCs/>");
        }
        if self.strike {
            p.push_str("<w:strike/>");
        }
        // Code in a link looks like a link too.
        if self.code && self.link {
            p.push_str("<w:color w:val=\"0563C1\"/><w:u w:val=\"single\"/>");
        }
        match self.script {
            Some(Script::Super) => p.push_str("<w:vertAlign w:val=\"superscript\"/>"),
            Some(Script::Sub) => p.push_str("<w:vertAlign w:val=\"subscript\"/>"),
            None => {}
        }
        if p.is_empty() {
            p
        } else {
            format!("<w:rPr>{p}</w:rPr>")
        }
    }
}

/// What the file couldn't hold, by kind.
#[derive(Default)]
struct Lost {
    formulas: usize,
    images: usize,
    svgs: usize,
}

impl Lost {
    fn warnings(&self) -> Vec<Warning> {
        [
            (
                self.formulas,
                "formula couldn't be written as Word math and is shown as TeX",
                "formulas couldn't be written as Word math and are shown as TeX",
            ),
            (
                self.images,
                "image couldn't be embedded and became its alt text",
                "images couldn't be embedded and became their alt text",
            ),
            (
                self.svgs,
                "SVG image became its alt text",
                "SVG images became their alt text",
            ),
        ]
        .into_iter()
        .filter(|(count, ..)| *count > 0)
        .map(|(count, one, many)| Warning {
            one,
            many,
            count,
            line: None,
            detail: None,
        })
        .collect()
    }
}

struct Writer {
    /// The notes' numbers by label, as typst numbers them (see
    /// [`Footnotes`]).
    notes: Footnotes,
    /// The notes' bodies, note `n`'s at `n - 1`, taken when it's written.
    note_bodies: Vec<Vec<Block>>,
    ids: DocumentIds,
    paper: Paper,
    media: Media,
    document_rels: Rels,
    footnote_rels: Rels,
    /// Writing a note's text, into `footnotes.xml`.
    in_note: bool,
    /// Whose headings are being written (see [`DocumentIds::next`]): 0 for
    /// the main text, `n` for note `n`, `None` for a note on the title or
    /// an author, which has no part.
    part: Option<usize>,
    /// Writing blocks read out of raw HTML, whose headings are in no part.
    in_raw: bool,
    /// The `<w:footnote>`s written, Word's note `n` at `n - 1`.
    footnotes: Vec<String>,
    /// The notes, by their numbers in [`Footnotes`], anchored so far.
    anchored: HashSet<usize>,
    /// The notes first referred to in the note being written, to be
    /// anchored after it (see [`Writer::anchor_notes`]).
    queue: Vec<usize>,
    /// The notes some reference other than their first refers to, whose
    /// first reference carries a bookmark the others point to.
    cross_referenced: HashSet<usize>,
    /// How many notes the title block has. Word numbers notes in the order
    /// they're anchored, so note `n` of [`Footnotes`] is Word's `n` plus
    /// these.
    title_notes: usize,
    /// Each list's start, `None` for bullets: its numbering in
    /// `numbering.xml`.
    lists: Vec<Option<u64>>,
    pending: Pending,
    /// The names of the bookmarks written; Word needs each to be unique.
    bookmarks: HashSet<String>,
    /// Drawings written, each needing an id of its own.
    drawings: usize,
    lost: Lost,
}

impl Writer {
    fn new(doc: &Document, base_dir: &Path, paper: Paper) -> Self {
        let (notes, note_bodies) = Footnotes::collect(doc);
        let cross_referenced = cross_referenced(&doc.blocks, &notes, &note_bodies);
        Writer {
            ids: DocumentIds::new(&doc.blocks, &note_bodies),
            notes,
            note_bodies,
            paper,
            media: Media::new(base_dir),
            document_rels: Rels::new(package::DOCUMENT_RELS.len()),
            footnote_rels: Rels::new(0),
            in_note: false,
            part: Some(0),
            in_raw: false,
            footnotes: Vec::new(),
            anchored: HashSet::new(),
            queue: Vec::new(),
            cross_referenced,
            title_notes: 0,
            lists: Vec::new(),
            pending: Pending::default(),
            bookmarks: HashSet::new(),
            drawings: 0,
            lost: Lost::default(),
        }
    }

    /// The relationships of the part being written.
    fn rels(&mut self) -> &mut Rels {
        if self.in_note {
            &mut self.footnote_rels
        } else {
            &mut self.document_rels
        }
    }

    /// The title, the authors and the date, in the styles pandoc's reader
    /// takes for the document's metadata, with the notes on the title and
    /// the authors marked where they're shown.
    fn title_block(&mut self, doc: &Document, shows_title: bool) -> String {
        let mut lines: Vec<(&'static str, &str, Option<NoteOn>)> = Vec::new();
        if let (true, Some(title)) = (shows_title, &doc.meta.title) {
            lines.push(("Title", title.as_str(), Some(NoteOn::Title)));
        }
        for (i, author) in doc.meta.authors.iter().enumerate() {
            if !author.trim().is_empty() {
                lines.push(("Author", author.as_str(), Some(NoteOn::Author(i))));
            }
        }
        if let Some(date) = doc.meta.date.as_deref().filter(|d| !d.trim().is_empty()) {
            lines.push(("Date", date, None));
        }
        let before = self.footnotes.len();
        let mut out = String::new();
        for (style, text, on) in lines {
            let mut runs = text_run(text, "");
            for body in on.map(|on| meta_notes(doc, on)).unwrap_or_default() {
                runs.push_str(&self.footnote(body, None, None));
            }
            out.push_str(&self.paragraph(Ctx::default(), Props::styled(style), &runs));
        }
        self.title_notes = self.footnotes.len() - before;
        out
    }

    fn blocks(&mut self, blocks: &[Block], ctx: Ctx) -> String {
        let mut out = String::new();
        for block in blocks {
            let written = self.block(block, ctx);
            // Word joins tables with nothing between them.
            if out.ends_with("</w:tbl>") && written.starts_with("<w:tbl>") {
                out.push_str("<w:p/>");
            }
            out.push_str(&written);
        }
        out
    }

    fn block(&mut self, block: &Block, ctx: Ctx) -> String {
        match block {
            Block::Heading { level, content } => {
                let id = match (self.in_raw, self.part) {
                    (false, Some(part)) => self.ids.next(part, content),
                    _ => self.ids.extra(content),
                };
                let runs = self.inlines(content, Fmt::default(), ctx);
                let runs = self.bookmarked(&id, &runs);
                let style = HEADINGS[usize::from((*level).clamp(1, 6)) - 1];
                self.paragraph(ctx, Props::styled(style), &runs)
            }
            Block::Paragraph(content) => {
                let runs = self.inlines(content, Fmt::default(), ctx);
                self.paragraph(ctx, Props::default(), &runs)
            }
            Block::Quote(children) => {
                let quoted = Ctx {
                    indent: ctx.indent + QUOTE_INDENT,
                    quote: true,
                    ..ctx
                };
                self.blocks(children, quoted)
            }
            Block::List(list) => self.list(list, ctx),
            // One paragraph, its lines broken, as pandoc's reader takes a
            // code block.
            Block::Code { code, .. } => self.paragraph(
                ctx,
                Props::styled("SourceCode"),
                &text_run(code.trim_end_matches('\n'), ""),
            ),
            Block::Math(tex) if tex.trim().is_empty() => String::new(),
            Block::Math(tex) => match self.math(tex, true) {
                Some(omml) => self.paragraph(
                    ctx,
                    Props::default(),
                    &format!("<m:oMathPara>{omml}</m:oMathPara>"),
                ),
                None => self.paragraph(ctx, Props::styled("SourceCode"), &text_run(tex.trim(), "")),
            },
            Block::Table(table) => self.table(table, ctx),
            Block::ThematicBreak => self.paragraph(
                ctx,
                Props {
                    rule: true,
                    ..Props::default()
                },
                "",
            ),
            // Written where they're first referred to.
            Block::FootnoteDefinition { .. } => String::new(),
            // An empty anchor, as the Typst reader puts before a numbered
            // equation, is where links to its id go: the next paragraph.
            Block::Raw { text, .. } if let Some(id) = lone_anchor(text) => {
                self.pending.bookmarks.push(id);
                String::new()
            }
            // Raw HTML shows its structure where the AST models it, and
            // its text where it doesn't (see the plain writer).
            Block::Raw { text, .. } => {
                let blocks: Vec<Block> = read::html::read_fragment(text)
                    .into_iter()
                    .filter_map(|block| match block {
                        Block::Raw { text, .. } => {
                            let text = read::html::text_of(&text);
                            (!text.trim().is_empty())
                                .then(|| Block::Paragraph(vec![Inline::Text(text)]))
                        }
                        other => Some(other),
                    })
                    .collect();
                let in_raw = std::mem::replace(&mut self.in_raw, true);
                let out = self.blocks(&blocks, ctx);
                self.in_raw = in_raw;
                out
            }
        }
    }

    /// A paragraph of `runs`, opening with what's pending: a list item's
    /// number, a note's mark, anchors.
    fn paragraph(&mut self, ctx: Ctx, props: Props, runs: &str) -> String {
        let pending = std::mem::take(&mut self.pending);
        let mut properties = String::new();
        if let Some(style) = props.style.or(ctx.style()) {
            properties.push_str(&format!("<w:pStyle w:val=\"{style}\"/>"));
        }
        if let Some(item) = pending.item {
            properties.push_str(&format!(
                "<w:numPr><w:ilvl w:val=\"{}\"/><w:numId w:val=\"{}\"/></w:numPr>",
                item.level, item.num
            ));
        }
        if props.rule {
            properties.push_str(
                "<w:pBdr><w:bottom w:val=\"single\" w:sz=\"6\" w:space=\"1\" w:color=\"A6A6A6\"/></w:pBdr>",
            );
        }
        // Indented explicitly, so lists and quotes nest in each other: a
        // list item's number hangs left of its text.
        match (pending.item, ctx.indent) {
            (Some(_), indent) => properties.push_str(&format!(
                "<w:ind w:left=\"{indent}\" w:hanging=\"{LIST_HANG}\"/>"
            )),
            (None, 0) => {}
            (None, indent) => properties.push_str(&format!("<w:ind w:left=\"{indent}\"/>")),
        }
        if let Some(jc) = props.jc {
            properties.push_str(&format!("<w:jc w:val=\"{jc}\"/>"));
        }
        let mut out = String::from("<w:p>");
        if !properties.is_empty() {
            out.push_str(&format!("<w:pPr>{properties}</w:pPr>"));
        }
        for id in &pending.bookmarks {
            out.push_str(&self.bookmarked(id, ""));
        }
        out.push_str(&pending.lead.unwrap_or_default());
        if let Some(done) = pending.item.and_then(|item| item.task) {
            out.push_str(&text_run(if done { "☒ " } else { "☐ " }, ""));
        }
        out.push_str(runs);
        out.push_str("</w:p>");
        out
    }

    /// A paragraph for anchors that no paragraph after them took, at the
    /// end of the text or of a note.
    fn leftover_bookmarks(&mut self, ctx: Ctx) -> String {
        if self.pending.bookmarks.is_empty() {
            String::new()
        } else {
            self.paragraph(ctx, Props::default(), "")
        }
    }

    /// `runs` inside a bookmark named for the anchor `id`, which links to
    /// it reach; `runs` alone if a bookmark has that name already.
    fn bookmarked(&mut self, id: &str, runs: &str) -> String {
        let name = bookmark_name(id);
        if !self.bookmarks.insert(name.clone()) {
            return runs.to_string();
        }
        let n = self.bookmarks.len();
        format!(
            "<w:bookmarkStart w:id=\"{n}\" w:name=\"{}\"/>{runs}<w:bookmarkEnd w:id=\"{n}\"/>",
            escape_attr(&name)
        )
    }

    /// Each item's first paragraph carries the list's number; what else it
    /// holds is indented to its text.
    fn list(&mut self, list: &List, ctx: Ctx) -> String {
        self.lists.push(list.start);
        let num = self.lists.len();
        let level = ctx.lists.min(8);
        let inside = Ctx {
            indent: ctx.indent + LIST_INDENT,
            lists: ctx.lists.saturating_add(1),
            tight: list.tight,
            ..ctx
        };
        let mut out = String::new();
        for item in &list.items {
            self.pending.item = Some(ItemMark {
                num,
                level,
                task: item.task,
            });
            let mut blocks = item.content.as_slice();
            if let Some(
                first @ (Block::Paragraph(_)
                | Block::Heading { .. }
                | Block::Code { .. }
                | Block::Math(_)
                | Block::ThematicBreak),
            ) = blocks.first()
            {
                let written = self.block(first, inside);
                // A block that wrote no paragraph (empty math) leaves the
                // number to a paragraph of its own.
                if self.pending.item.is_some() {
                    out.push_str(&self.paragraph(inside, Props::default(), ""));
                }
                out.push_str(&written);
                blocks = &blocks[1..];
            } else {
                // A list, quote or table can't carry the number.
                out.push_str(&self.paragraph(inside, Props::default(), ""));
            }
            out.push_str(&self.blocks(blocks, inside));
        }
        out
    }

    fn table(&mut self, table: &Table, ctx: Ctx) -> String {
        let columns = table
            .header
            .len()
            .max(table.rows.iter().map(Vec::len).max().unwrap_or(0));
        if columns == 0 {
            return String::new();
        }
        let count = u32::try_from(columns).unwrap_or(u32::MAX);
        let width = self
            .paper
            .text_width()
            .saturating_sub(ctx.indent)
            .max(count.saturating_mul(360));
        let column = width / count;
        let mut out = format!(
            "<w:tbl><w:tblPr><w:tblStyle w:val=\"Table\"/><w:tblW w:w=\"{width}\" w:type=\"dxa\"/>"
        );
        if ctx.indent > 0 {
            out.push_str(&format!(
                "<w:tblInd w:w=\"{}\" w:type=\"dxa\"/>",
                ctx.indent
            ));
        }
        out.push_str(
            "<w:tblLook w:val=\"04A0\" w:firstRow=\"1\" w:lastRow=\"0\" w:firstColumn=\"0\" \
             w:lastColumn=\"0\" w:noHBand=\"0\" w:noVBand=\"1\"/></w:tblPr><w:tblGrid>",
        );
        for _ in 0..columns {
            out.push_str(&format!("<w:gridCol w:w=\"{column}\"/>"));
        }
        out.push_str("</w:tblGrid>");
        let cells = Ctx {
            indent: 0,
            quote: false,
            tight: true,
            cell: Some(column),
            ..ctx
        };
        let size = (columns, column);
        if !table.header.is_empty() {
            out.push_str(&self.table_row(&table.header, true, size, &table.align, cells));
        }
        for row in &table.rows {
            out.push_str(&self.table_row(row, false, size, &table.align, cells));
        }
        out.push_str("</w:tbl>");
        out
    }

    /// A row of a table of `columns` columns, `width` twips each, filled
    /// out to all of them. The header row repeats on each page the table
    /// runs onto.
    fn table_row(
        &mut self,
        row: &[Vec<Inline>],
        header: bool,
        (columns, width): (usize, u32),
        align: &[Align],
        ctx: Ctx,
    ) -> String {
        let mut out = String::from("<w:tr>");
        if header {
            out.push_str("<w:trPr><w:tblHeader/></w:trPr>");
        }
        for i in 0..columns {
            let runs = match row.get(i) {
                Some(cell) => self.inlines(cell, Fmt::default(), ctx),
                None => String::new(),
            };
            let props = Props {
                style: Some(if ctx.note { "FootnoteText" } else { "Compact" }),
                jc: match align.get(i) {
                    Some(Align::Left) => Some("left"),
                    Some(Align::Center) => Some("center"),
                    Some(Align::Right) => Some("right"),
                    _ => None,
                },
                rule: false,
            };
            let paragraph = self.paragraph(ctx, props, &runs);
            out.push_str(&format!(
                "<w:tc><w:tcPr><w:tcW w:w=\"{width}\" w:type=\"dxa\"/></w:tcPr>{paragraph}</w:tc>"
            ));
        }
        out.push_str("</w:tr>");
        out
    }

    fn inlines(&mut self, inlines: &[Inline], fmt: Fmt, ctx: Ctx) -> String {
        let mut out = String::new();
        let mut i = 0;
        while let Some(inline) = inlines.get(i) {
            if let Some(id) = inline_anchor(&inlines[i..]) {
                out.push_str(&self.bookmarked(&id, ""));
                i += 2;
                continue;
            }
            self.inline(&mut out, inline, fmt, ctx);
            i += 1;
        }
        out
    }

    fn inline(&mut self, out: &mut String, inline: &Inline, fmt: Fmt, ctx: Ctx) {
        let mut styled = |w: &mut Self, content: &[Inline], fmt: Fmt| {
            out.push_str(&w.inlines(content, fmt, ctx));
        };
        match inline {
            Inline::Text(text) => out.push_str(&text_run(text, &fmt.properties())),
            Inline::Emph(c) => styled(
                self,
                c,
                Fmt {
                    italic: true,
                    ..fmt
                },
            ),
            Inline::Strong(c) => styled(self, c, Fmt { bold: true, ..fmt }),
            Inline::Strikethrough(c) => styled(
                self,
                c,
                Fmt {
                    strike: true,
                    ..fmt
                },
            ),
            Inline::Superscript(c) => styled(
                self,
                c,
                Fmt {
                    script: Some(Script::Super),
                    ..fmt
                },
            ),
            Inline::Subscript(c) => styled(
                self,
                c,
                Fmt {
                    script: Some(Script::Sub),
                    ..fmt
                },
            ),
            Inline::Code(code) => out.push_str(&text_run(
                &code.replace('\n', " "),
                &Fmt { code: true, ..fmt }.properties(),
            )),
            Inline::Math(tex) => match self.math(tex, false) {
                Some(omml) => out.push_str(&omml),
                None => out.push_str(&text_run(tex, &Fmt { code: true, ..fmt }.properties())),
            },
            Inline::Link {
                url,
                title,
                content,
            } => {
                let link = self.link(url, title.as_deref(), content, fmt, ctx);
                out.push_str(&link);
            }
            Inline::Image { url, title, alt } => {
                let image = self.image(url, title.as_deref(), alt, fmt, ctx);
                out.push_str(&image);
            }
            Inline::FootnoteRef(label) => {
                let reference = self.note_reference(label, fmt);
                out.push_str(&reference);
            }
            Inline::LineBreak => out.push_str("<w:r><w:br/></w:r>"),
            Inline::SoftBreak => out.push_str(&text_run(" ", &fmt.properties())),
            // An anchor's opening tag, as text has one, is where links to
            // its id go.
            Inline::Raw { text, .. } => match lone_anchor(&format!("{text}</a>")) {
                Some(id) => {
                    let anchor = self.bookmarked(&id, "");
                    out.push_str(&anchor);
                }
                None => out.push_str(&text_run(&read::html::text_of(text), &fmt.properties())),
            },
        }
    }

    /// `tex` as Office Math, or `None`, counted, where it can't be, for the
    /// TeX to be shown instead.
    fn math(&mut self, tex: &str, display: bool) -> Option<String> {
        // Display mode always: inline, the HTML writer reworks `aligned`
        // rows for browsers, which Word doesn't need.
        let mathml = mathml(tex, DisplayMode::Block);
        let omml = if mathml.starts_with("<math") {
            omml::from_mathml(&mathml, display)
        } else {
            None
        };
        if omml.is_none() {
            self.lost.formulas += 1;
        }
        omml
    }

    /// A link to a web address or a file, or, for `#id`, to the bookmark
    /// of the heading or anchor with that id. Word can't nest links, so
    /// one inside another is its text.
    fn link(
        &mut self,
        url: &str,
        title: Option<&str>,
        content: &[Inline],
        fmt: Fmt,
        ctx: Ctx,
    ) -> String {
        if fmt.link || url.is_empty() || url == "#" {
            return self.inlines(content, fmt, ctx);
        }
        let inner = self.inlines(content, Fmt { link: true, ..fmt }, ctx);
        let target = match url.strip_prefix('#') {
            Some(id) => format!(
                "w:anchor=\"{}\"",
                escape_attr(&bookmark_name(&percent_decode(id)))
            ),
            None => format!("r:id=\"{}\"", self.rels().id(RelKind::Hyperlink, url)),
        };
        let tooltip = title
            .map(|t| format!(" w:tooltip=\"{}\"", escape_attr(t)))
            .unwrap_or_default();
        format!("<w:hyperlink {target}{tooltip} w:history=\"1\">{inner}</w:hyperlink>")
    }

    /// An image in the line, at its size at 96 pixels an inch, shrunk to
    /// fit the column (inside a cell's margins) and the page; or, where it
    /// can't be packaged, its alt text.
    fn image(&mut self, url: &str, title: Option<&str>, alt: &str, fmt: Fmt, ctx: Ctx) -> String {
        let index = match self.media.add(url) {
            Ok(index) => index,
            Err(why) => {
                match why {
                    Unpackaged::Svg => self.lost.svgs += 1,
                    Unpackaged::Other => self.lost.images += 1,
                }
                let text = if alt.is_empty() {
                    "[image]".to_string()
                } else {
                    format!("[{alt}]")
                };
                return text_run(&text, &fmt.properties());
            }
        };
        let name = self.media.files[index].name.clone();
        let rel = self.rels().id(RelKind::Image, &name);
        let file = &self.media.files[index];
        const EMU_PER_PIXEL: f64 = 9525.0;
        const EMU_PER_TWIP: f64 = 635.0;
        let column = match ctx.cell {
            Some(cell) => cell.saturating_sub(216),
            None => self.paper.text_width().saturating_sub(ctx.indent),
        };
        let max_width = f64::from(column.max(720)) * EMU_PER_TWIP;
        let max_height = f64::from(self.paper.text_height()) * EMU_PER_TWIP;
        let (width, height) = (
            f64::from(file.width) * EMU_PER_PIXEL,
            f64::from(file.height) * EMU_PER_PIXEL,
        );
        let scale = (max_width / width).min(max_height / height).min(1.0);
        let (cx, cy) = (
            (width * scale).round().max(1.0) as u64,
            (height * scale).round().max(1.0) as u64,
        );
        self.drawings += 1;
        let id = self.drawings;
        let alt = escape_attr(alt);
        let title = title
            .map(|t| format!(" title=\"{}\"", escape_attr(t)))
            .unwrap_or_default();
        format!(
            "<w:r><w:drawing><wp:inline distT=\"0\" distB=\"0\" distL=\"0\" distR=\"0\">\
             <wp:extent cx=\"{cx}\" cy=\"{cy}\"/><wp:effectExtent l=\"0\" t=\"0\" r=\"0\" b=\"0\"/>\
             <wp:docPr id=\"{id}\" name=\"Picture {id}\" descr=\"{alt}\"{title}/>\
             <wp:cNvGraphicFramePr><a:graphicFrameLocks noChangeAspect=\"1\"/></wp:cNvGraphicFramePr>\
             <a:graphic><a:graphicData uri=\"http://schemas.openxmlformats.org/drawingml/2006/picture\">\
             <pic:pic><pic:nvPicPr><pic:cNvPr id=\"{id}\" name=\"{}\" descr=\"{alt}\"/>\
             <pic:cNvPicPr><a:picLocks noChangeAspect=\"1\"/></pic:cNvPicPr></pic:nvPicPr>\
             <pic:blipFill><a:blip r:embed=\"{rel}\"/><a:stretch><a:fillRect/></a:stretch></pic:blipFill>\
             <pic:spPr><a:xfrm><a:off x=\"0\" y=\"0\"/><a:ext cx=\"{cx}\" cy=\"{cy}\"/></a:xfrm>\
             <a:prstGeom prst=\"rect\"><a:avLst/></a:prstGeom></pic:spPr>\
             </pic:pic></a:graphicData></a:graphic></wp:inline></w:drawing></w:r>",
            escape_attr(name.trim_start_matches("media/"))
        )
    }

    /// A reference to a note. Its first reference in the main text anchors
    /// it (see [`Writer::anchor_notes`]); Word can't nest notes, so one
    /// first referred to in a note is anchored after that note's. Other
    /// references show its number through a cross-reference to its first.
    fn note_reference(&mut self, label: &str, fmt: Fmt) -> String {
        let Some(n) = self.notes.number(label) else {
            return text_run(&format!("[^{label}]"), &fmt.properties());
        };
        if self.in_note || self.anchored.contains(&n) {
            if self.in_note && !self.anchored.contains(&n) {
                self.queue.push(n);
            }
            return note_cross_reference(n, n + self.title_notes);
        }
        self.anchor_notes(n)
    }

    /// Anchors note `n` here, followed by the notes first referred to in
    /// its text, each followed by those first referred to in its own, and
    /// so on: the order typst numbers them in, which Word numbers them in
    /// too. A stack rather than recursion, so a long chain of notes inside
    /// notes can't run out of it.
    fn anchor_notes(&mut self, n: usize) -> String {
        let mut out = String::new();
        let mut stack = vec![vec![n].into_iter()];
        while let Some(next) = stack.last_mut() {
            let Some(n) = next.next() else {
                stack.pop();
                continue;
            };
            if !self.anchored.insert(n) {
                continue;
            }
            let body = std::mem::take(&mut self.note_bodies[n - 1]);
            let bookmark = self.cross_referenced.contains(&n).then(|| note_bookmark(n));
            let queue = std::mem::take(&mut self.queue);
            out.push_str(&self.footnote(&body, Some(n), bookmark.as_deref()));
            let inside = std::mem::replace(&mut self.queue, queue);
            stack.push(inside.into_iter());
        }
        out
    }

    /// Writes `body` as Word's next footnote, its headings in `part` (see
    /// [`Writer::part`]), and returns the reference to it, inside the
    /// bookmark `bookmark` if one's given.
    fn footnote(&mut self, body: &[Block], part: Option<usize>, bookmark: Option<&str>) -> String {
        let id = self.footnotes.len() + 1;
        // The paragraph the reference is in waits for what's pending.
        let pending = std::mem::take(&mut self.pending);
        let in_note = std::mem::replace(&mut self.in_note, true);
        let outer_part = std::mem::replace(&mut self.part, part);
        let in_raw = std::mem::replace(&mut self.in_raw, false);
        let ctx = Ctx {
            note: true,
            ..Ctx::default()
        };
        let mut xml = format!("<w:footnote w:id=\"{id}\">");
        if matches!(body.first(), Some(Block::Paragraph(_))) {
            self.pending.lead = Some(NOTE_MARK.to_string());
        } else {
            xml.push_str(&self.paragraph(ctx, Props::default(), NOTE_MARK));
        }
        xml.push_str(&self.blocks(body, ctx));
        xml.push_str(&self.leftover_bookmarks(ctx));
        end_after_table(&mut xml);
        xml.push_str("</w:footnote>");
        self.footnotes.push(xml);
        self.pending = pending;
        self.in_note = in_note;
        self.part = outer_part;
        self.in_raw = in_raw;
        let reference = format!(
            "<w:r><w:rPr><w:rStyle w:val=\"FootnoteReference\"/></w:rPr><w:footnoteReference w:id=\"{id}\"/></w:r>"
        );
        match bookmark {
            Some(name) => self.bookmarked(name, &reference),
            None => reference,
        }
    }
}

/// The notes, by their numbers in [`Footnotes`], that a reference other
/// than their first in the main text refers to: those referred to twice,
/// or from a note.
fn cross_referenced(blocks: &[Block], notes: &Footnotes, bodies: &[Vec<Block>]) -> HashSet<usize> {
    let mut in_text = HashMap::new();
    count_references(blocks, &mut in_text);
    let mut in_notes = HashMap::new();
    for body in bodies {
        count_references(body, &mut in_notes);
    }
    in_text
        .iter()
        .filter(|&(_, &count)| count > 1)
        .chain(&in_notes)
        .filter_map(|(label, _)| notes.number(label))
        .collect()
}

/// How many references each note label has in `blocks`, outside their
/// footnote definitions.
fn count_references(blocks: &[Block], counts: &mut HashMap<String, usize>) {
    fn in_inlines(inlines: &[Inline], counts: &mut HashMap<String, usize>) {
        for inline in inlines {
            match inline {
                Inline::FootnoteRef(label) => *counts.entry(label.clone()).or_default() += 1,
                Inline::Emph(c)
                | Inline::Strong(c)
                | Inline::Strikethrough(c)
                | Inline::Superscript(c)
                | Inline::Subscript(c)
                | Inline::Link { content: c, .. } => in_inlines(c, counts),
                _ => {}
            }
        }
    }
    for block in blocks {
        match block {
            Block::Heading { content, .. } | Block::Paragraph(content) => {
                in_inlines(content, counts)
            }
            Block::Quote(children) => count_references(children, counts),
            Block::List(list) => list
                .items
                .iter()
                .for_each(|item| count_references(&item.content, counts)),
            Block::Table(table) => table
                .header
                .iter()
                .chain(table.rows.iter().flatten())
                .for_each(|cell| in_inlines(cell, counts)),
            Block::FootnoteDefinition { .. }
            | Block::Code { .. }
            | Block::Math(_)
            | Block::ThematicBreak
            | Block::Raw { .. } => {}
        }
    }
}

/// The bookmark around the first reference to note `n` (of
/// [`Footnotes`]); a leading `_` hides it in Word's bookmark list.
fn note_bookmark(n: usize) -> String {
    format!("_RefFn{n}")
}

/// A cross-reference to note `n` (of [`Footnotes`]): a field showing the
/// number of the note whose first reference its bookmark holds, which Word
/// keeps up to date as notes are added. It shows `number`, Word's number
/// for the note, until Word updates it.
fn note_cross_reference(n: usize, number: usize) -> String {
    format!(
        "<w:r><w:fldChar w:fldCharType=\"begin\"/></w:r>\
         <w:r><w:instrText xml:space=\"preserve\"> NOTEREF {} \\f \\h </w:instrText></w:r>\
         <w:r><w:fldChar w:fldCharType=\"separate\"/></w:r>\
         <w:r><w:rPr><w:rStyle w:val=\"FootnoteReference\"/></w:rPr><w:t>{number}</w:t></w:r>\
         <w:r><w:fldChar w:fldCharType=\"end\"/></w:r>",
        note_bookmark(n)
    )
}

/// The bookmark name for the anchor `id`: the id itself, which pandoc
/// reads back as the heading's, with `_` for the spaces a name can't hold,
/// unless it's longer than the 40 characters Word keeps of a name; then
/// its start and a hash of the whole.
fn bookmark_name(id: &str) -> String {
    let name: String = id
        .chars()
        .map(|c| if c.is_whitespace() { '_' } else { c })
        .collect();
    if name.chars().count() <= 40 {
        return name;
    }
    let start: String = name.chars().take(31).collect();
    let hash = Sha256::digest(id.as_bytes());
    let hex: String = hash[..4].iter().map(|b| format!("{b:02x}")).collect();
    format!("{start}_{hex}")
}

/// A paragraph after a table that `xml` ends with: Word ends the text and
/// each note with one.
fn end_after_table(xml: &mut String) {
    if xml.ends_with("</w:tbl>") {
        xml.push_str("<w:p/>");
    }
}

/// A run of `text` with the run properties `properties`: tabs and line
/// breaks as Word's, the rest as text.
fn text_run(text: &str, properties: &str) -> String {
    if text.is_empty() {
        return String::new();
    }
    let mut out = format!("<w:r>{properties}");
    for (i, line) in text.split('\n').enumerate() {
        if i > 0 {
            out.push_str("<w:br/>");
        }
        for (j, piece) in line.split('\t').enumerate() {
            if j > 0 {
                out.push_str("<w:tab/>");
            }
            if !piece.is_empty() {
                out.push_str(&format!(
                    "<w:t xml:space=\"preserve\">{}</w:t>",
                    escape_text(piece)
                ));
            }
        }
    }
    out.push_str("</w:r>");
    out
}

/// `text` as XML character data, without the control characters XML can't
/// hold.
fn escape_text(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '\t' | '\n' => out.push(c),
            c if c < ' ' || c == '\u{FFFE}' || c == '\u{FFFF}' => {}
            c => out.push(c),
        }
    }
    out
}

/// `text` as an XML attribute value in double quotes.
fn escape_attr(text: &str) -> String {
    escape_text(text)
        .replace('"', "&quot;")
        .replace('\n', "&#10;")
        .replace('\t', "&#9;")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::converter::document::binaries::find_pandoc_binary;
    use crate::converter::document::native::read::markdown;
    use crate::test_tools::installed;
    use std::io::{Cursor, Read};
    use std::path::PathBuf;

    /// A DOCX's files by name, in order.
    struct Package {
        names: Vec<String>,
        files: HashMap<String, Vec<u8>>,
    }

    impl Package {
        fn text(&self, name: &str) -> String {
            String::from_utf8(self.files[name].clone()).unwrap()
        }

        fn document(&self) -> String {
            self.text("word/document.xml")
        }

        fn footnotes(&self) -> String {
            self.text("word/footnotes.xml")
        }
    }

    fn open(docx: &[u8]) -> Package {
        let mut archive = zip::ZipArchive::new(Cursor::new(docx)).unwrap();
        let mut names = Vec::new();
        let mut files = HashMap::new();
        for i in 0..archive.len() {
            let mut file = archive.by_index(i).unwrap();
            let mut data = Vec::new();
            file.read_to_end(&mut data).unwrap();
            names.push(file.name().to_string());
            files.insert(file.name().to_string(), data);
        }
        Package { names, files }
    }

    /// `doc` written with its images in `base`, checked (see
    /// [`assert_package_is_sound`]), and its warnings.
    fn written(doc: &Document, base: &Path) -> (Package, Vec<Warning>) {
        let (docx, warnings) = write(doc, base).unwrap();
        let package = open(&docx);
        assert_package_is_sound(&package);
        (package, warnings)
    }

    fn docx(md: &str) -> Package {
        written(&markdown::read(md), Path::new(".")).0
    }

    /// Every part parses; the content types name every part, which the
    /// relationships point at; every relationship a part uses, every note
    /// referred to and every list numbered is there.
    fn assert_package_is_sound(package: &Package) {
        assert_eq!(package.names[0], "[Content_Types].xml");
        for (name, data) in &package.files {
            if name.ends_with(".xml") || name.ends_with(".rels") {
                let text = std::str::from_utf8(data).unwrap();
                roxmltree::Document::parse(text).unwrap_or_else(|e| panic!("{name}: {e}\n{text}"));
            }
        }
        let types = package.text("[Content_Types].xml");
        for name in &package.names {
            let ext = name.rsplit('.').next().unwrap();
            assert!(
                types.contains(&format!("PartName=\"/{name}\""))
                    || types.contains(&format!("Extension=\"{ext}\"")),
                "{name} has no content type"
            );
        }
        for (part, rels) in [
            ("word/document.xml", "word/_rels/document.xml.rels"),
            ("word/footnotes.xml", "word/_rels/footnotes.xml.rels"),
        ] {
            let rels = package.text(rels);
            let rels = roxmltree::Document::parse(&rels).unwrap();
            let mut ids = HashSet::new();
            for rel in rels
                .descendants()
                .filter(|n| n.has_tag_name("Relationship"))
            {
                ids.insert(rel.attribute("Id").unwrap().to_string());
                if rel.attribute("TargetMode") != Some("External") {
                    let target = format!("word/{}", rel.attribute("Target").unwrap());
                    assert!(package.files.contains_key(&target), "{target} is missing");
                }
            }
            let text = package.text(part);
            let xml = roxmltree::Document::parse(&text).unwrap();
            for node in xml.descendants() {
                for attr in node.attributes() {
                    if attr.namespace() == Some(OFFICE_RELS_NS) {
                        assert!(ids.contains(attr.value()), "{part}: no {}", attr.value());
                    }
                }
            }
        }
        let notes = package.footnotes();
        for id in attribute_values(&package.document(), "footnoteReference", "id") {
            assert!(
                notes.contains(&format!("<w:footnote w:id=\"{id}\">")),
                "note {id}"
            );
        }
        let numbering = package.text("word/numbering.xml");
        for id in attribute_values(&package.document(), "numId", "val") {
            assert!(
                numbering.contains(&format!("<w:num w:numId=\"{id}\">")),
                "list {id}"
            );
        }
    }

    const OFFICE_RELS_NS: &str =
        "http://schemas.openxmlformats.org/officeDocument/2006/relationships";

    /// The values of the `w:{attribute}` of each `w:{element}` in `xml`.
    fn attribute_values(xml: &str, element: &str, attribute: &str) -> Vec<String> {
        let w = "http://schemas.openxmlformats.org/wordprocessingml/2006/main";
        roxmltree::Document::parse(xml)
            .unwrap()
            .descendants()
            .filter(|n| n.has_tag_name((w, element)))
            .filter_map(|n| n.attribute((w, attribute)).map(str::to_string))
            .collect()
    }

    fn fixtures() -> PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/docs")
    }

    #[test]
    fn every_fixture_writes_a_sound_package() {
        let dir = fixtures();
        for entry in std::fs::read_dir(&dir).unwrap() {
            let path = entry.unwrap().path();
            let source = std::fs::read_to_string(&path).unwrap();
            let doc = match path.extension().and_then(|e| e.to_str()) {
                Some("md") => markdown::read(&source),
                Some("html") => read::html::read(&source),
                Some("txt") => read::plain::read(&source),
                Some("typ") => read::typst::read_in_reporting(&source, &dir).0,
                _ => continue,
            };
            let (docx, _) = write(&doc, &dir).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
            assert_package_is_sound(&open(&docx));
        }
    }

    #[test]
    fn headings_take_styles_with_outline_levels_and_are_linked_to() {
        let package = docx(
            "# One\n\nSee [two](#two) and [the web](https://e.org \"Web\").\n\n## Two\n\n###### Six\n",
        );
        let styles = package.text("word/styles.xml");
        for level in 1..=6 {
            assert!(
                styles.contains(&format!(
                    "<w:style w:type=\"paragraph\" w:styleId=\"Heading{level}\"><w:name w:val=\"heading {level}\"/>"
                )) && styles.contains(&format!("<w:outlineLvl w:val=\"{}\"/>", level - 1)),
                "{level}"
            );
        }
        let document = package.document();
        for expected in [
            "<w:pStyle w:val=\"Heading2\"/></w:pPr><w:bookmarkStart w:id=\"2\" w:name=\"two\"/>",
            "<w:hyperlink w:anchor=\"two\" w:history=\"1\"><w:r><w:rPr><w:rStyle w:val=\"Hyperlink\"/></w:rPr>",
            "<w:hyperlink r:id=\"rId5\" w:tooltip=\"Web\" w:history=\"1\">",
            "<w:pStyle w:val=\"Heading6\"/>",
        ] {
            assert!(document.contains(expected), "{expected}\n{document}");
        }
        assert!(
            package
                .text("word/_rels/document.xml.rels")
                .contains("Target=\"https://e.org\" TargetMode=\"External\"")
        );
    }

    #[test]
    fn long_ids_get_bookmark_names_word_keeps() {
        let id = "a-heading-whose-id-is-longer-than-forty-characters";
        let name = bookmark_name(id);
        assert_eq!(name.chars().count(), 40);
        assert!(name.starts_with("a-heading-whose-id-is-longer-th"));
        assert_ne!(name, bookmark_name(&format!("{id}-2")));
        assert_eq!(bookmark_name("short"), "short");
        assert_eq!(bookmark_name("with space"), "with_space");
    }

    #[test]
    fn an_empty_document_has_a_paragraph() {
        assert!(docx("").document().contains("<w:body><w:p/><w:sectPr>"));
    }

    #[test]
    fn lists_number_from_their_start_and_nest() {
        let package = docx("3. three\n4. four\n   - inner\n\n     more\n- [x] done\n");
        let numbering = package.text("word/numbering.xml");
        assert!(
            numbering.contains(
                "<w:lvl w:ilvl=\"0\"><w:start w:val=\"3\"/><w:numFmt w:val=\"decimal\"/><w:lvlText w:val=\"%1.\"/>"
            ),
            "{numbering}"
        );
        assert!(numbering.contains("<w:numFmt w:val=\"bullet\"/><w:lvlText w:val=\"◦\"/>"));
        let document = package.document();
        assert!(
            document.contains(
                "<w:numPr><w:ilvl w:val=\"1\"/><w:numId w:val=\"2\"/></w:numPr><w:ind w:left=\"1440\" w:hanging=\"360\"/>"
            ),
            "{document}"
        );
        // A paragraph after an item's first is indented to its text.
        assert!(
            document.contains("<w:p><w:pPr><w:ind w:left=\"1440\"/></w:pPr><w:r><w:t xml:space=\"preserve\">more</w:t>"),
            "{document}"
        );
        assert!(
            document.contains("<w:t xml:space=\"preserve\">☒ </w:t>"),
            "{document}"
        );
    }

    #[test]
    fn quotes_code_and_rules_take_their_styles() {
        let document =
            docx("> quoted\n>\n> > deeper\n\n```\nfn a() {\n\tb\n}\n```\n\n---\n").document();
        for expected in [
            "<w:pStyle w:val=\"Quote\"/><w:ind w:left=\"720\"/>",
            "<w:pStyle w:val=\"Quote\"/><w:ind w:left=\"1440\"/>",
            "<w:pStyle w:val=\"SourceCode\"/></w:pPr><w:r><w:t xml:space=\"preserve\">fn a() {</w:t><w:br/><w:tab/>\
             <w:t xml:space=\"preserve\">b</w:t><w:br/><w:t xml:space=\"preserve\">}</w:t></w:r>",
            "<w:pBdr><w:bottom ",
        ] {
            assert!(document.contains(expected), "{expected}\n{document}");
        }
    }

    #[test]
    fn inline_formatting_becomes_run_properties() {
        let document =
            docx("*i* **b** ~~s~~ H~2~O x^2^ `c<d` [***both***](https://e.org)\\\nnext\n")
                .document();
        for expected in [
            "<w:r><w:rPr><w:i/><w:iCs/></w:rPr><w:t xml:space=\"preserve\">i</w:t></w:r>",
            "<w:rPr><w:b/><w:bCs/></w:rPr><w:t xml:space=\"preserve\">b</w:t>",
            "<w:rPr><w:strike/></w:rPr>",
            "<w:rPr><w:vertAlign w:val=\"subscript\"/></w:rPr><w:t xml:space=\"preserve\">2</w:t>",
            "<w:rPr><w:vertAlign w:val=\"superscript\"/></w:rPr>",
            "<w:rPr><w:rStyle w:val=\"VerbatimChar\"/></w:rPr><w:t xml:space=\"preserve\">c&lt;d</w:t>",
            "<w:rPr><w:rStyle w:val=\"Hyperlink\"/><w:b/><w:bCs/><w:i/><w:iCs/></w:rPr>",
            "<w:r><w:br/></w:r>",
        ] {
            assert!(document.contains(expected), "{expected}\n{document}");
        }
    }

    #[test]
    fn tables_have_a_header_row_and_stay_apart() {
        let document =
            docx("| a | b |\n|:--|--:|\n| 1 |\n\n<!-- -->\n\n| c |\n|---|\n| 2 |\n").document();
        assert!(
            document.contains("<w:tr><w:trPr><w:tblHeader/></w:trPr><w:tc>"),
            "{document}"
        );
        assert!(document.contains("<w:jc w:val=\"right\"/>"), "{document}");
        // The short row is filled out to both columns.
        let rows = document.split("<w:tr>").nth(2).unwrap();
        assert_eq!(rows.matches("<w:tc>").count(), 2, "{rows}");
        // Two tables in a row have a paragraph between them, and the text
        // ends with one.
        assert!(document.contains("</w:tbl><w:p/><w:tbl>"), "{document}");
        assert!(document.contains("</w:tbl><w:p/><w:sectPr>"), "{document}");
    }

    #[test]
    fn notes_are_numbered_as_typst_numbers_them() {
        // b holds c; a is referred to twice.
        let package =
            docx("A[^a] B[^b] again[^a].\n\n[^a]: Note a.\n[^b]: Note b[^c].\n[^c]: Note c.\n");
        let document = package.document();
        let ids = attribute_values(&document, "footnoteReference", "id");
        assert_eq!(ids, ["1", "2", "3"]);
        // c is anchored right after b, and its text marks it by its number.
        assert!(
            document.contains(
                "<w:footnoteReference w:id=\"2\"/></w:r><w:bookmarkStart w:id=\"2\" w:name=\"_RefFn3\"/>"
            ),
            "{document}"
        );
        assert!(
            document.contains(" NOTEREF _RefFn1 \\f \\h </w:instrText></w:r><w:r><w:fldChar w:fldCharType=\"separate\"/></w:r>\
                 <w:r><w:rPr><w:rStyle w:val=\"FootnoteReference\"/></w:rPr><w:t>1</w:t>"),
            "{document}"
        );
        let notes = package.footnotes();
        assert!(notes.contains("NOTEREF _RefFn3 \\f \\h"), "{notes}");
        assert!(
            notes.contains(
                "<w:footnote w:id=\"1\"><w:p><w:pPr><w:pStyle w:val=\"FootnoteText\"/></w:pPr>\
                 <w:r><w:rPr><w:rStyle w:val=\"FootnoteReference\"/></w:rPr><w:footnoteRef/></w:r>"
            ),
            "{notes}"
        );
        // The separators come first.
        assert!(notes.contains("<w:footnote w:type=\"separator\" w:id=\"-1\">"));
    }

    #[test]
    fn diamond_nested_notes_are_anchored_in_order() {
        // A -> B, C; B -> C, D: C must still be anchored before D.
        let package = docx(
            "Text[^a] again[^a].\n\n\
             [^a]: Note A[^b][^c].\n\
             [^b]: Note B[^c][^d].\n\
             [^c]: Note C.\n\
             [^d]: Note D.\n",
        );
        let document = package.document();
        assert_eq!(
            attribute_values(&document, "footnoteReference", "id"),
            ["1", "2", "3", "4"]
        );
        assert_eq!(
            attribute_values(&document, "bookmarkStart", "name"),
            ["_RefFn1", "_RefFn2", "_RefFn3", "_RefFn4"]
        );
        for id in 1..=4 {
            assert!(
                document.contains(&format!(
                    "w:name=\"_RefFn{id}\"/><w:r><w:rPr><w:rStyle w:val=\"FootnoteReference\"/></w:rPr><w:footnoteReference w:id=\"{id}\"/></w:r>"
                )),
                "note {id}:\n{document}"
            );
        }
        let notes = package.footnotes();
        for (id, label) in [(1, "Note A"), (2, "Note B"), (3, "Note C"), (4, "Note D")] {
            let note = notes
                .split(&format!("<w:footnote w:id=\"{id}\">"))
                .nth(1)
                .and_then(|s| s.split("</w:footnote>").next())
                .unwrap();
            assert!(note.contains(label), "note {id} ({label}):\n{note}");
        }
    }

    #[test]
    fn a_note_starting_with_a_list_gets_its_mark_first() {
        let notes =
            docx("A[^a].\n\n[^a]:\n    - item\n\n    | t |\n    |---|\n    | 1 |\n").footnotes();
        let note = notes.split("<w:footnote w:id=\"1\">").nth(1).unwrap();
        assert!(
            note.starts_with(&format!(
                "<w:p><w:pPr><w:pStyle w:val=\"FootnoteText\"/></w:pPr>{NOTE_MARK}</w:p><w:p>"
            )),
            "{note}"
        );
        // A note ending with a table ends with a paragraph.
        assert!(note.contains("</w:tbl><w:p/></w:footnote>"), "{note}");
    }

    /// The title block marks the notes on the title and the authors, which
    /// Word numbers before the body's.
    #[test]
    fn notes_on_the_title_and_authors_are_marked_in_the_title_block() {
        let mut doc = super::super::tests::noted();
        doc.blocks[0] = Block::Paragraph(vec![
            Inline::Text("Body".into()),
            Inline::FootnoteRef("x".into()),
            Inline::FootnoteRef("x".into()),
        ]);
        doc.blocks.push(Block::FootnoteDefinition {
            label: "x".into(),
            content: vec![Block::Paragraph(vec![Inline::Text("On body".into())])],
        });
        let (package, _) = written(&doc, Path::new("."));
        let document = package.document();
        assert!(
            document.contains(
                "<w:pStyle w:val=\"Title\"/></w:pPr><w:r><w:t xml:space=\"preserve\">T</w:t></w:r>\
                 <w:r><w:rPr><w:rStyle w:val=\"FootnoteReference\"/></w:rPr><w:footnoteReference w:id=\"1\"/>"
            ),
            "{document}"
        );
        assert!(
            document.contains("<w:t xml:space=\"preserve\">A</w:t></w:r><w:r><w:rPr><w:rStyle w:val=\"FootnoteReference\"/></w:rPr><w:footnoteReference w:id=\"2\"/>"),
            "{document}"
        );
        // The body's note is Word's third, as its cross-reference says.
        assert!(
            document.contains("<w:footnoteReference w:id=\"3\"/>"),
            "{document}"
        );
        assert!(document.contains("<w:t>3</w:t>"), "{document}");
        let core = package.text("docProps/core.xml");
        assert!(
            core.contains("<dc:title>T</dc:title><dc:creator>A; B</dc:creator>"),
            "{core}"
        );
    }

    #[test]
    fn a_title_the_text_opens_with_isnt_repeated() {
        let document = docx("---\ntitle: T\nauthor: A\n---\n\n# T\n\nBody.\n").document();
        assert!(!document.contains("w:val=\"Title\""), "{document}");
        let heading = document.find("Heading1").unwrap();
        let author = document.find("w:val=\"Author\"").unwrap();
        assert!(heading < author, "{document}");
    }

    #[test]
    fn images_are_embedded_at_their_size_or_become_their_alt_text() {
        let dir = tempfile::tempdir().unwrap();
        ::image::RgbImage::new(200, 100)
            .save(dir.path().join("a.png"))
            .unwrap();
        ::image::RgbImage::new(4000, 100)
            .save(dir.path().join("wide.png"))
            .unwrap();
        std::fs::write(dir.path().join("v.svg"), "<svg/>").unwrap();
        let doc = markdown::read(
            "![a](a.png \"T\") ![again](a.png) ![wide](wide.png) ![v](v.svg) \
             ![remote](https://e.org/r.png) ![](gone.png)\n\n[^n]\n\n[^n]: In a note: ![a](a.png)\n",
        );
        let (package, warnings) = written(&doc, dir.path());
        assert!(package.files.contains_key("word/media/image1.png"));
        assert!(package.files.contains_key("word/media/image2.png"));
        assert!(!package.files.contains_key("word/media/image3.png"));
        let document = package.document();
        // 200 × 100 pixels at 96 an inch.
        assert!(
            document.contains("<wp:extent cx=\"1905000\" cy=\"952500\"/>")
                && document.contains("descr=\"a\" title=\"T\"/>")
                && document.contains("<a:blip r:embed=\"rId5\"/>"),
            "{document}"
        );
        assert_eq!(
            document.matches("r:embed=\"rId5\"").count(),
            2,
            "{document}"
        );
        // Shrunk to the text width.
        let width = u64::from(Paper::named(typst::default_paper()).text_width()) * 635;
        assert!(
            document.contains(&format!(
                "<wp:extent cx=\"{width}\" cy=\"{}\"/>",
                (width as f64 / 40.0).round()
            )),
            "{document}"
        );
        for alt in ["[v]", "[remote]", "[image]"] {
            assert!(document.contains(alt), "{alt}\n{document}");
        }
        // The note's image has a relationship of the notes' own.
        assert!(
            package
                .text("word/_rels/footnotes.xml.rels")
                .contains("Id=\"rId1\" Type=\"http://schemas.openxmlformats.org/officeDocument/2006/relationships/image\" Target=\"media/image1.png\"")
        );
        // In a table, an image fits its cell.
        let table = markdown::read("| a | b |\n|---|---|\n| ![w](wide.png) | x |\n");
        let (cells, _) = written(&table, dir.path());
        let column = Paper::named(typst::default_paper()).text_width() / 2;
        let width = u64::from(column - 216) * 635;
        assert!(
            cells
                .document()
                .contains(&format!("<wp:extent cx=\"{width}\" ")),
            "{}",
            cells.document()
        );
        let messages: Vec<String> = warnings.iter().map(Warning::message).collect();
        assert_eq!(
            messages,
            [
                "2 images couldn't be embedded and became their alt text",
                "1 SVG image became its alt text"
            ]
        );
    }

    #[test]
    fn math_is_office_math_or_shown_as_tex() {
        let doc = markdown::read("Inline $x^2$ and $\\boxed{y}$.\n\n$$\n\\frac{a}{b}\n$$\n");
        let (package, warnings) = written(&doc, Path::new("."));
        let document = package.document();
        assert!(document.contains("<m:oMath><m:sSup>"), "{document}");
        assert!(
            document.contains("<w:p><m:oMathPara><m:oMath><m:f>"),
            "{document}"
        );
        assert!(
            document.contains("<w:rStyle w:val=\"VerbatimChar\"/></w:rPr><w:t xml:space=\"preserve\">\\boxed{y}</w:t>"),
            "{document}"
        );
        let messages: Vec<String> = warnings.iter().map(Warning::message).collect();
        assert_eq!(
            messages,
            ["1 formula couldn't be written as Word math and is shown as TeX"]
        );
    }

    #[test]
    fn raw_html_shows_its_structure_or_its_text() {
        let document = docx(
            "<a id=\"here\"></a>\n\nText with <kbd>Ctrl</kbd> and <a id=\"there\"></a>a spot.\n\n\
             <div><h2>Raw heading</h2><p>Raw <b>bold</b></p></div>\n",
        )
        .document();
        for expected in [
            "<w:bookmarkStart w:id=\"1\" w:name=\"here\"/><w:bookmarkEnd w:id=\"1\"/>",
            "<w:bookmarkStart w:id=\"2\" w:name=\"there\"/><w:bookmarkEnd w:id=\"2\"/>",
            "<w:t xml:space=\"preserve\">Ctrl</w:t>",
            "<w:pStyle w:val=\"Heading2\"/></w:pPr><w:bookmarkStart w:id=\"3\" w:name=\"raw-heading\"/>",
        ] {
            assert!(document.contains(expected), "{expected}\n{document}");
        }
    }

    #[test]
    fn text_is_escaped_and_the_language_declared() {
        let package = docx("---\nlang: zh-Hant\n---\n\na & b < c \u{1} \"q\"\n");
        assert!(
            package
                .document()
                .contains("<w:t xml:space=\"preserve\">a &amp; b &lt; c  \"q\"</w:t>")
        );
        assert!(
            package
                .text("word/styles.xml")
                .contains("<w:lang w:eastAsia=\"zh-TW\"/>")
        );
        assert!(
            package
                .text("docProps/core.xml")
                .contains("<dc:language>zh-Hant</dc:language>")
        );
        let plain = docx("Just text.\n");
        assert!(!plain.text("word/styles.xml").contains("<w:lang"));
    }

    /// What pandoc writes when it reads `docx`, given the writer's
    /// `options` (`-t markdown`). `None` where pandoc isn't installed (see
    /// [`installed`]).
    fn pandoc_read_back(docx: &[u8], options: &[&str]) -> Option<String> {
        let pandoc = installed("pandoc", find_pandoc_binary())?;
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("in.docx");
        std::fs::write(&path, docx).unwrap();
        let output = std::process::Command::new(pandoc)
            .args(["-f", "docx", "--wrap=none"])
            .args(options)
            .arg(&path)
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        Some(String::from_utf8_lossy(&output.stdout).into_owned())
    }

    /// Our DOCX, read back by pandoc's DOCX reader, has the source's
    /// structure and text. Skipped where pandoc isn't installed.
    #[test]
    fn pandoc_reads_our_docx_back_with_the_same_structure() {
        /// Headings, then counts of tables, code blocks, display math,
        /// notes, list items and links, allowing for how pandoc's GFM
        /// writer represents them.
        fn outline(doc: &Document) -> (Vec<(u8, String)>, [usize; 6]) {
            fn walk(blocks: &[Block], counts: &mut [usize; 6]) {
                for block in blocks {
                    match block {
                        Block::Table(_) => counts[0] += 1,
                        Block::Raw { text, .. } if text.trim_start().starts_with("<table") => {
                            counts[0] += 1
                        }
                        Block::Code { lang: Some(l), .. } if l == "math" => counts[2] += 1,
                        Block::Code { .. } => counts[1] += 1,
                        Block::Math(_) => counts[2] += 1,
                        Block::FootnoteDefinition { content, .. } => {
                            counts[3] += 1;
                            walk(content, counts);
                        }
                        Block::List(list) => {
                            counts[4] += list.items.len();
                            for item in &list.items {
                                walk(&item.content, counts);
                            }
                        }
                        Block::Quote(children) => walk(children, counts),
                        Block::Paragraph(content) => {
                            counts[5] += content
                                .iter()
                                .filter(|i| matches!(i, Inline::Link { .. }))
                                .count()
                        }
                        _ => {}
                    }
                }
            }
            let headings = doc
                .blocks
                .iter()
                .filter_map(|b| match b {
                    Block::Heading { level, content } => Some((*level, inline_text(content))),
                    _ => None,
                })
                .collect();
            let mut counts = [0; 6];
            walk(&doc.blocks, &mut counts);
            (headings, counts)
        }
        /// The words of `doc`'s text, without the marks GFM gives math.
        fn words(doc: &Document) -> Vec<String> {
            doc.plain_text()
                .replace(['`', '$'], "")
                .split_whitespace()
                .map(str::to_string)
                .collect()
        }
        let dir = fixtures();
        for name in ["kitchen-sink.md", "pymupdf-output.md", "cjk.md"] {
            let mut doc = markdown::read(&std::fs::read_to_string(dir.join(name)).unwrap());
            // The title block's text is metadata to pandoc, but only where
            // it opens the document (see the next test).
            doc.meta = Default::default();
            let (docx, _) = write(&doc, &dir).unwrap();
            let Some(gfm) = pandoc_read_back(&docx, &["-t", "gfm"]) else {
                return;
            };
            let back = markdown::read(&gfm);
            assert_eq!(outline(&back), outline(&doc), "{name}:\n{gfm}");
            assert_eq!(words(&back), words(&doc), "{name}:\n{gfm}");
        }
    }

    /// Formulas, notes, links to headings and the title come back as
    /// pandoc reads them from Word's own files.
    #[test]
    fn pandoc_reads_back_math_notes_links_and_metadata() {
        let doc = markdown::read(
            "---\ntitle: T\nauthor: A\n---\n\n\
             # Start\n\nSee [the end](#the-end), $x^{2} + \\frac{a}{b}$[^1] and again[^1].\n\n\
             $$\n\\sum_{i=1}^{n} i = \\frac{n(n+1)}{2}\n$$\n\n\
             $$\n\\begin{aligned} a &= b \\\\ c &= d \\end{aligned}\n$$\n\n\
             # The End\n\n[^1]: A note with $\\sqrt{2}$.\n",
        );
        let (docx, _) = write(&doc, Path::new(".")).unwrap();
        let Some(markdown) = pandoc_read_back(&docx, &["-t", "markdown", "-s"]) else {
            return;
        };
        for expected in [
            "title: T",
            "author: A",
            "[the end](#the-end)",
            "$x^{2} + \\frac{a}{b}$[^1] and again^1^",
            "$$\\sum_{i = 1}^{n}i = \\frac{n(n + 1)}{2}$$",
            "\\begin{aligned}",
            "[^1]: A note with $\\sqrt{2}$.",
        ] {
            assert!(markdown.contains(expected), "{expected}\n{markdown}");
        }
    }

    /// macOS's own DOCX reader, which Pages and TextEdit share, reads our
    /// files' text.
    #[cfg(target_os = "macos")]
    #[test]
    fn textutil_reads_our_docx() {
        let dir = fixtures();
        let doc = markdown::read(&std::fs::read_to_string(dir.join("kitchen-sink.md")).unwrap());
        let (docx, _) = write(&doc, &dir).unwrap();
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("kitchen-sink.docx");
        std::fs::write(&path, docx).unwrap();
        let output = std::process::Command::new("/usr/bin/textutil")
            .args(["-convert", "txt", "-stdout"])
            .arg(&path)
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        let text = String::from_utf8_lossy(&output.stdout);
        for expected in [
            "Kitchen Sink",
            "Ann Lee",
            "A paragraph with emphasis, strong, strike, code, H2O, x2, a link",
            "\tFirst",
            "\tnested bullet",
            "☒ done task",
            "A block quote spanning two lines.",
            "梨子",
            "很甜",
            "Snake_case_identifiers and 3 * 4 stay readable.",
        ] {
            assert!(text.contains(expected), "{expected}\n{text}");
        }
    }
}

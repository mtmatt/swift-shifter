//! [`Document`] → ODT, an OpenDocument text file: a zip of XML parts, as
//! LibreOffice writes them. `content.xml` holds the text, in the named
//! styles `styles.xml` defines (headings, quotations, preformatted text,
//! lists, …), so a word processor shows them for the reader to restyle;
//! `meta.xml` the title, authors and language. Images are packaged under
//! `Pictures/`, and each formula is a MathML object of its own (`Object
//! N/content.xml`).

mod package;
mod styles;
#[cfg(test)]
mod tests;

use std::borrow::Cow;
use std::collections::HashSet;
use std::path::Path;

use pulldown_latex::config::DisplayMode;

use super::xhtml::{escape_attr, escape_text, escape_text_into};
use super::{
    DocumentIds, Footnotes, inline_anchor, lone_anchor, meta_notes, meta_notes_in_text,
    meta_notes_markable,
};
use crate::converter::document::native::Warning;
use crate::converter::document::native::ast::{
    Align, Block, Document, Inline, List, ListItem, NoteOn, Table, inline_text,
};
use crate::converter::document::native::{read, typst};
use package::{Images, Picture, Unpackaged};
use styles::{
    AUTHOR, AutoStyles, BULLETS, DATE, EMPHASIS, FOOTNOTE, FORMULA_FRAME, HORIZONTAL_LINE,
    IMAGE_FRAME, LINK, LIST, NOTE_ANCHOR, NUMBERS, PREFORMATTED, Page, QUOTATIONS, SOURCE_TEXT,
    STRIKETHROUGH, STRONG, SUBSCRIPT, SUPERSCRIPT, TABLE_CONTENTS, TABLE_HEADING, TEXT_BODY, TITLE,
    VISITED_LINK, cm,
};

/// Render `doc` as ODT, its images read from `base_dir`. Also returns
/// what the file couldn't hold.
pub fn write(doc: &Document, base_dir: &Path) -> Result<(Vec<u8>, Vec<Warning>), String> {
    let page = Page::for_paper(typst::default_paper());
    write_on(doc, base_dir, page)
}

fn write_on(
    doc: &Document,
    base_dir: &Path,
    page: Page,
) -> Result<(Vec<u8>, Vec<Warning>), String> {
    // A document that opens with its title as a heading shows that rather
    // than a title of its own (as the plain-text writer does).
    let opens_with_title = matches!(
        doc.blocks.first(),
        Some(Block::Heading { content, .. })
            if Some(inline_text(content).as_str()) == doc.meta.title.as_deref()
    );
    // The title block marks the notes on the title and authors where it
    // shows them; where it can't, a paragraph naming them refers to them.
    let marks_meta_notes = !opens_with_title
        && meta_notes_markable(doc)
        && doc.meta.notes.iter().all(|note| match note.on {
            NoteOn::Title => doc.meta.title.is_some(),
            NoteOn::Author(i) => i < doc.meta.authors.len(),
        });
    let doc = if marks_meta_notes {
        Cow::Borrowed(doc)
    } else {
        meta_notes_in_text(doc)
    };
    let mut w = Writer::new(&doc, base_dir, page);
    if opens_with_title {
        w.block(&doc.blocks[0]);
        w.byline(&doc, false);
        w.blocks(&doc.blocks[1..]);
    } else {
        w.title(&doc, marks_meta_notes);
        w.byline(&doc, marks_meta_notes);
        w.blocks(&doc.blocks);
    }
    // Anchors at the end mark an empty paragraph.
    if !w.pending_bookmarks.is_empty() {
        w.paragraph(TEXT_BODY, |_| {});
    }

    let lang = doc.effective_lang();
    let content = format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n\
         <office:document-content {} office:version=\"1.3\">\n\
         <office:automatic-styles>\n{}</office:automatic-styles>\n\
         <office:body>\n<office:text>\n{}</office:text>\n</office:body>\n</office:document-content>\n",
        styles::NAMESPACES,
        w.styles.xml(),
        w.out
    );
    let mut files: Vec<(String, Vec<u8>)> = vec![
        ("content.xml".into(), content.into_bytes()),
        (
            "styles.xml".into(),
            styles::styles_xml(lang.as_deref(), page).into_bytes(),
        ),
        (
            "meta.xml".into(),
            package::meta_xml(&doc, lang.as_deref()).into_bytes(),
        ),
        (
            "settings.xml".into(),
            package::SETTINGS_XML.as_bytes().to_vec(),
        ),
    ];
    for (i, formula) in w.formulas.iter().enumerate() {
        files.push((
            format!("{}/content.xml", package::formula_dir(i + 1)),
            formula.clone().into_bytes(),
        ));
    }
    let pictures = std::mem::take(&mut w.images.pictures);
    for picture in &pictures {
        files.push((picture.path.clone(), picture.data.clone()));
    }
    let manifest = package::manifest_xml(&files, &pictures, w.formulas.len());
    let odt = package::zip(&manifest, &files)?;
    Ok((odt, w.lost.warnings()))
}

/// What the file left out, or holds otherwise than the document.
#[derive(Debug, Default)]
struct Lost {
    remote_images: usize,
    svg_images: usize,
    unreadable_images: usize,
    formulas_as_tex: usize,
    notes_in_notes: usize,
}

impl Lost {
    fn warnings(&self) -> Vec<Warning> {
        [
            (
                self.remote_images,
                "remote image became its alt text",
                "remote images became their alt text",
            ),
            (
                self.svg_images,
                "SVG image became its alt text",
                "SVG images became their alt text",
            ),
            (
                self.unreadable_images,
                "missing or unreadable image became its alt text",
                "missing or unreadable images became their alt text",
            ),
            (
                self.formulas_as_tex,
                "formula couldn't be converted to MathML and is shown as TeX",
                "formulas couldn't be converted to MathML and are shown as TeX",
            ),
            (
                self.notes_in_notes,
                "note inside a note was placed after the note it's in",
                "notes inside notes were placed after the notes they're in",
            ),
        ]
        .into_iter()
        .filter(|(count, _, _)| *count > 0)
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

/// Where the writer is, which picks the styles of what it writes.
#[derive(Debug, Clone, Copy)]
struct Ctx {
    /// The named style of an ordinary paragraph here: body text, a tight
    /// list's, a note's.
    text: &'static str,
    /// In a note, whose quotes indent its own style.
    note: bool,
    /// How many quotes deep.
    quotes: u8,
    /// Inside a link, which can't hold another.
    link: bool,
    /// The widest an image can be here, in cm.
    image_width: f64,
}

/// A list the writer is inside.
#[derive(Debug)]
struct OpenList {
    /// The number of the next item, for a numbered list.
    next: Option<u64>,
    /// Whether its `text:list` is open: a table closes it (see
    /// [`Writer::table`]).
    open: bool,
    /// Whether its open item is a `text:list-header`: the rest of an item
    /// after a table.
    in_header: bool,
}

struct Writer<'a> {
    /// `office:text`'s content so far.
    out: String,
    styles: AutoStyles,
    images: Images<'a>,
    /// Each formula's MathML object; formula `i` is `Object {i + 1}`.
    formulas: Vec<String>,
    /// Frames written, each named after its number.
    frames: usize,
    tables: usize,
    page: Page,
    notes: Footnotes,
    /// The body of note `n` at `n - 1`, taken when it's written.
    note_bodies: Vec<Vec<Block>>,
    /// Whether note `n` (at `n - 1`) is written, or will be after the note
    /// being written.
    note_written: Vec<bool>,
    /// Notes on the title and authors, marked before the body's, which
    /// they come before in number.
    meta_note_count: usize,
    /// While writing a note, the notes first referred to in it, which ODF
    /// can't hold there: they follow it.
    deferred: Option<Vec<usize>>,
    ids: DocumentIds,
    /// The part of [`DocumentIds`] whose headings are being written: `None`
    /// for those in no part (raw HTML's, the title's notes').
    part: Option<usize>,
    bookmarks: HashSet<String>,
    /// Anchors met between paragraphs, marked at the next one's start.
    pending_bookmarks: Vec<String>,
    /// The lists the text being written is in, outermost first.
    lists: Vec<OpenList>,
    ctx: Ctx,
    lost: Lost,
}

impl<'a> Writer<'a> {
    fn new(doc: &Document, base_dir: &'a Path, page: Page) -> Self {
        let (notes, note_bodies) = Footnotes::collect(doc);
        Writer {
            out: String::new(),
            styles: AutoStyles::default(),
            images: Images::new(base_dir),
            formulas: Vec::new(),
            frames: 0,
            tables: 0,
            page,
            ids: DocumentIds::new(&doc.blocks, &note_bodies),
            note_written: vec![false; note_bodies.len()],
            notes,
            note_bodies,
            meta_note_count: 0,
            deferred: None,
            part: Some(0),
            bookmarks: HashSet::new(),
            pending_bookmarks: Vec::new(),
            lists: Vec::new(),
            ctx: Ctx {
                text: TEXT_BODY,
                note: false,
                quotes: 0,
                link: false,
                image_width: page.text_width(),
            },
            lost: Lost::default(),
        }
    }

    /// The title, with its notes when `notes`.
    fn title(&mut self, doc: &Document, notes: bool) {
        let Some(title) = &doc.meta.title else {
            return;
        };
        self.paragraph(TITLE, |w| {
            escape_text_into(&mut w.out, title);
            if notes {
                w.mark_meta_notes(doc, NoteOn::Title);
            }
        });
    }

    /// The authors and date under the title, the authors with their
    /// notes when `notes`.
    fn byline(&mut self, doc: &Document, notes: bool) {
        for (i, author) in doc.meta.authors.iter().enumerate() {
            self.paragraph(AUTHOR, |w| {
                escape_text_into(&mut w.out, author);
                if notes {
                    w.mark_meta_notes(doc, NoteOn::Author(i));
                }
            });
        }
        if let Some(date) = &doc.meta.date {
            self.paragraph(DATE, |w| escape_text_into(&mut w.out, date));
        }
    }

    /// The notes on the title or an author, as `on` says.
    fn mark_meta_notes(&mut self, doc: &Document, on: NoteOn) {
        for body in meta_notes(doc, on) {
            self.meta_note_count += 1;
            let n = self.meta_note_count;
            self.note(&format!("ftn-meta-{n}"), n, body, None);
        }
    }

    fn blocks(&mut self, blocks: &[Block]) {
        for block in blocks {
            self.block(block);
        }
    }

    fn block(&mut self, block: &Block) {
        match block {
            Block::Heading { level, content } => {
                let level = (*level).clamp(1, 6);
                let id = match self.part {
                    Some(part) => self.ids.next(part, content),
                    None => self.ids.extra(content),
                };
                self.reopen_lists(false);
                self.out.push_str(&format!(
                    "<text:h text:style-name=\"Heading_20_{level}\" text:outline-level=\"{level}\">"
                ));
                self.open_bookmarks();
                self.bookmark(id);
                self.inlines(content);
                self.out.push_str("</text:h>\n");
            }
            // An anchor alone marks the next paragraph, rather than an
            // empty one of its own.
            Block::Paragraph(content)
                if let [_, _] = content.as_slice()
                    && let Some(id) = inline_anchor(content) =>
            {
                self.pending_bookmarks.push(id);
            }
            Block::Paragraph(content) => {
                // An image on its own is centred, as a figure.
                let align =
                    matches!(content.as_slice(), [Inline::Image { .. }]).then_some("center");
                let style = self.paragraph_style(self.text_style(), align);
                self.paragraph(&style, |w| w.inlines(content));
            }
            Block::Quote(children) => {
                let quotes = self.ctx.quotes;
                self.ctx.quotes = quotes.saturating_add(1);
                self.blocks(children);
                self.ctx.quotes = quotes;
            }
            Block::List(list) => self.list(list),
            Block::Code { code, .. } => self.preformatted(code),
            Block::Math(tex) => match package::mathml(tex, DisplayMode::Block) {
                Some(mathml) => {
                    let style = self.paragraph_style(self.text_style(), Some("center"));
                    self.paragraph(&style, |w| w.formula(mathml, tex));
                }
                None => {
                    self.lost.formulas_as_tex += 1;
                    self.preformatted(tex.trim());
                }
            },
            Block::Table(table) => self.table(table),
            Block::ThematicBreak => self.paragraph(HORIZONTAL_LINE, |_| {}),
            // Written where they're first referred to.
            Block::FootnoteDefinition { .. } => {}
            Block::Raw { text, .. } => match lone_anchor(text) {
                Some(id) => self.pending_bookmarks.push(id),
                // What the HTML reader reads of it, and the text of what it
                // keeps raw. (Re-reading a raw block would return it
                // unchanged, forever.)
                None => {
                    let blocks: Vec<Block> = read::html::read_fragment(text)
                        .into_iter()
                        .map(|block| match block {
                            Block::Raw { text, .. } => {
                                Block::Paragraph(vec![Inline::Text(read::html::text_of(&text))])
                            }
                            other => other,
                        })
                        .collect();
                    let part = self.part.take();
                    self.blocks(&blocks);
                    self.part = part;
                }
            },
        }
    }

    /// Preformatted `text`, a paragraph a line, as word processors keep
    /// code (and readers of ODT read it back).
    fn preformatted(&mut self, text: &str) {
        let style = self.paragraph_style(PREFORMATTED, None);
        for line in text.strip_suffix('\n').unwrap_or(text).split('\n') {
            let line = line.strip_suffix('\r').unwrap_or(line);
            self.paragraph(&style, |w| push_preserved(&mut w.out, line));
        }
    }

    /// The named style of an ordinary paragraph here.
    fn text_style(&self) -> &'static str {
        match (self.ctx.quotes, self.ctx.note) {
            (0, _) => self.ctx.text,
            (_, true) => FOOTNOTE,
            (_, false) => QUOTATIONS,
        }
    }

    /// The style of a paragraph of named style `base` here, aligned
    /// `align`: indented as deep as the quotes it's in, beyond the one
    /// `Quotations` indents itself.
    fn paragraph_style(&mut self, base: &'static str, align: Option<&'static str>) -> String {
        let quotes = match base {
            QUOTATIONS if self.ctx.quotes <= 1 => 0,
            _ => self.ctx.quotes,
        };
        self.styles.paragraph(base, quotes, align)
    }

    /// A `text:p` of `style`, with what `write` writes.
    fn paragraph(&mut self, style: &str, write: impl FnOnce(&mut Self)) {
        self.reopen_lists(false);
        self.out
            .push_str(&format!("<text:p text:style-name=\"{style}\">"));
        self.open_bookmarks();
        write(self);
        self.out.push_str("</text:p>\n");
    }

    fn open_bookmarks(&mut self) {
        for id in std::mem::take(&mut self.pending_bookmarks) {
            self.bookmark(id);
        }
    }

    /// A place links to `#id` go to. Each name marks one place: the first.
    fn bookmark(&mut self, id: String) {
        if !self.bookmarks.contains(&id) {
            self.out.push_str(&format!(
                "<text:bookmark text:name=\"{}\"/>",
                escape_attr(&id)
            ));
            self.bookmarks.insert(id);
        }
    }

    fn list(&mut self, list: &List) {
        self.reopen_lists(false);
        let style = self.list_style(list.start, self.lists.len() + 1);
        self.out
            .push_str(&format!("<text:list text:style-name=\"{style}\">\n"));
        self.lists.push(OpenList {
            next: list.start,
            in_header: false,
            open: true,
        });
        let ctx = self.ctx;
        if !ctx.note {
            self.ctx.text = if list.tight { LIST } else { TEXT_BODY };
        }
        for item in &list.items {
            self.reopen_lists(true);
            self.out.push_str("<text:list-item>");
            let open = self.lists.last_mut().expect("the list is open");
            open.in_header = false;
            if let Some(next) = &mut open.next {
                *next = next.saturating_add(1);
            }
            self.item(item);
            let open = self.lists.last().expect("the list is open");
            if open.open {
                self.out.push_str(if open.in_header {
                    "</text:list-header>\n"
                } else {
                    "</text:list-item>\n"
                });
            }
        }
        self.ctx = ctx;
        if self.lists.pop().is_some_and(|list| list.open) {
            self.out.push_str("</text:list>\n");
        }
    }

    /// Opens the lists a table closed (see [`Writer::table`]) again,
    /// outermost first, numbered on where they were: each holding the rest
    /// of its item in a `text:list-header`, which has no number, but the
    /// innermost where `new_item` is about to be opened in it.
    fn reopen_lists(&mut self, new_item: bool) {
        let last = self.lists.len().saturating_sub(1);
        for depth in 0..self.lists.len() {
            if self.lists[depth].open {
                continue;
            }
            let style = self.list_style(self.lists[depth].next, depth + 1);
            self.out
                .push_str(&format!("<text:list text:style-name=\"{style}\">"));
            let list = &mut self.lists[depth];
            list.open = true;
            if !(new_item && depth == last) {
                self.out.push_str("<text:list-header>");
                list.in_header = true;
            }
        }
    }

    /// The style of a list `level` deep (1 for one in no other) that starts
    /// at `start` (bullets for `None`).
    fn list_style(&mut self, start: Option<u64>, level: usize) -> String {
        match start {
            None => BULLETS.to_string(),
            Some(1) => NUMBERS.to_string(),
            Some(start) => self.styles.numbered_list(start, level),
        }
    }

    fn item(&mut self, item: &ListItem) {
        let start = self.out.len();
        let mark = |done: bool| if done { "☒" } else { "☐" };
        match (item.task, item.content.first()) {
            (Some(done), Some(Block::Paragraph(content))) => {
                let mut first = vec![Inline::Text(format!("{} ", mark(done)))];
                first.extend(content.iter().cloned());
                self.block(&Block::Paragraph(first));
                self.blocks(&item.content[1..]);
            }
            (Some(done), _) => {
                self.block(&Block::Paragraph(vec![Inline::Text(mark(done).into())]));
                self.blocks(&item.content);
            }
            (None, _) => self.blocks(&item.content),
        }
        // An item with nothing to show still shows its bullet or number.
        if self.out.len() == start {
            let style = self.paragraph_style(self.text_style(), None);
            self.paragraph(&style, |_| {});
        }
    }

    /// A table. A list item can't hold one, so the lists it's in are
    /// closed before it, and opened again where there's more of them (see
    /// [`Writer::reopen_lists`]).
    fn table(&mut self, table: &Table) {
        let columns = table
            .header
            .len()
            .max(table.rows.iter().map(Vec::len).max().unwrap_or(0));
        if columns == 0 {
            return;
        }
        for depth in (0..self.lists.len()).rev() {
            let list = &mut self.lists[depth];
            if list.open {
                list.open = false;
                self.out.push_str(if list.in_header {
                    "</text:list-header>"
                } else {
                    "</text:list-item>"
                });
                self.out.push_str("</text:list>\n");
            }
        }

        self.tables += 1;
        let styles = self
            .styles
            .table(self.tables, columns, self.page.text_width());
        self.out.push_str(&format!(
            "<table:table table:name=\"Table{}\" table:style-name=\"{}\">\n\
             <table:table-column table:style-name=\"{}\" table:number-columns-repeated=\"{columns}\"/>\n",
            self.tables, styles.table, styles.column
        ));
        // Its cells' paragraphs are in no list.
        let lists = std::mem::take(&mut self.lists);
        let ctx = self.ctx;
        // A cell's padding is 0.1 cm on each side.
        self.ctx.image_width = (self.page.text_width() / columns as f64 - 0.2).max(0.5);
        if !table.header.is_empty() {
            self.out
                .push_str("<table:table-header-rows>\n<table:table-row>");
            self.row(
                table,
                &table.header,
                columns,
                TABLE_HEADING,
                styles.header_cell,
            );
            self.out
                .push_str("</table:table-row>\n</table:table-header-rows>\n");
        }
        for row in &table.rows {
            self.out.push_str("<table:table-row>");
            self.row(table, row, columns, TABLE_CONTENTS, styles.cell);
            self.out.push_str("</table:table-row>\n");
        }
        self.ctx = ctx;
        self.lists = lists;
        self.out.push_str("</table:table>\n");
    }

    /// A row of `columns` cells, those past the end of `cells` empty.
    fn row(
        &mut self,
        table: &Table,
        cells: &[Vec<Inline>],
        columns: usize,
        base: &'static str,
        cell_style: &str,
    ) {
        for i in 0..columns {
            let align = match table.align.get(i).copied().unwrap_or(Align::Default) {
                Align::Default => None,
                Align::Left => Some("start"),
                Align::Center => Some("center"),
                Align::Right => Some("end"),
            };
            let style = self.styles.paragraph(base, 0, align);
            self.out.push_str(&format!(
                "<table:table-cell table:style-name=\"{cell_style}\" office:value-type=\"string\">"
            ));
            self.paragraph(&style, |w| {
                if let Some(cell) = cells.get(i) {
                    w.inlines(cell);
                }
            });
            self.out.push_str("</table:table-cell>");
        }
    }

    fn inlines(&mut self, inlines: &[Inline]) {
        let mut i = 0;
        while i < inlines.len() {
            // An empty anchor, as Markdown gives it: two raw tags.
            if let Some(id) = inline_anchor(&inlines[i..]) {
                self.bookmark(id);
                i += 2;
                continue;
            }
            self.inline(&inlines[i]);
            i += 1;
        }
    }

    fn inline(&mut self, inline: &Inline) {
        match inline {
            Inline::Text(text) => escape_text_into(&mut self.out, text),
            Inline::Emph(content) => self.span(EMPHASIS, content),
            Inline::Strong(content) => self.span(STRONG, content),
            Inline::Strikethrough(content) => self.span(STRIKETHROUGH, content),
            Inline::Superscript(content) => self.span(SUPERSCRIPT, content),
            Inline::Subscript(content) => self.span(SUBSCRIPT, content),
            Inline::Code(code) => {
                self.out
                    .push_str(&format!("<text:span text:style-name=\"{SOURCE_TEXT}\">"));
                push_preserved(&mut self.out, code);
                self.out.push_str("</text:span>");
            }
            Inline::Math(tex) => match package::mathml(tex, DisplayMode::Inline) {
                Some(mathml) => self.formula(mathml, tex),
                None => {
                    self.lost.formulas_as_tex += 1;
                    self.out
                        .push_str(&format!("<text:span text:style-name=\"{SOURCE_TEXT}\">"));
                    push_preserved(&mut self.out, tex);
                    self.out.push_str("</text:span>");
                }
            },
            Inline::Link {
                url,
                title,
                content,
            } => self.link(url, title.as_deref(), content),
            Inline::Image { url, title, alt } => self.image(url, title.as_deref(), alt),
            Inline::FootnoteRef(label) => self.footnote_ref(label),
            Inline::LineBreak => self.out.push_str("<text:line-break/>"),
            Inline::SoftBreak => self.out.push(' '),
            Inline::Raw { text, .. } => {
                escape_text_into(&mut self.out, &read::html::text_of(text));
            }
        }
    }

    fn span(&mut self, style: &str, content: &[Inline]) {
        self.out
            .push_str(&format!("<text:span text:style-name=\"{style}\">"));
        self.inlines(content);
        self.out.push_str("</text:span>");
    }

    fn link(&mut self, url: &str, title: Option<&str>, content: &[Inline]) {
        if self.ctx.link {
            self.inlines(content);
            return;
        }
        let title = title
            .map(|t| format!(" office:title=\"{}\"", escape_attr(t)))
            .unwrap_or_default();
        self.out.push_str(&format!(
            "<text:a xlink:type=\"simple\" xlink:href=\"{}\"{title} \
             text:style-name=\"{LINK}\" text:visited-style-name=\"{VISITED_LINK}\">",
            escape_attr(&href(url))
        ));
        self.ctx.link = true;
        self.inlines(content);
        self.ctx.link = false;
        self.out.push_str("</text:a>");
    }

    fn image(&mut self, url: &str, title: Option<&str>, alt: &str) {
        let picture = match self.images.add(url) {
            Ok(i) => &self.images.pictures[i],
            Err(why) => {
                match why {
                    Unpackaged::Remote => self.lost.remote_images += 1,
                    Unpackaged::Svg => self.lost.svg_images += 1,
                    Unpackaged::Unreadable => self.lost.unreadable_images += 1,
                }
                let alt = if alt.is_empty() { "image" } else { alt };
                escape_text_into(&mut self.out, &format!("[{alt}]"));
                return;
            }
        };
        let (width, height) = frame_size(picture, self.ctx.image_width, self.page.text_height());
        let path = escape_attr(&picture.path);
        let media_type = picture.media_type;
        self.frames += 1;
        self.out.push_str(&format!(
            "<draw:frame draw:style-name=\"{IMAGE_FRAME}\" draw:name=\"Image{}\" text:anchor-type=\"as-char\" \
             svg:width=\"{}cm\" svg:height=\"{}cm\" draw:z-index=\"0\">\
             <draw:image xlink:href=\"{path}\" xlink:type=\"simple\" xlink:show=\"embed\" xlink:actuate=\"onLoad\" draw:mime-type=\"{media_type}\"/>",
            self.frames,
            cm(width),
            cm(height)
        ));
        if let Some(title) = title.filter(|t| !t.is_empty()) {
            self.out
                .push_str(&format!("<svg:title>{}</svg:title>", escape_text(title)));
        }
        if !alt.is_empty() {
            self.out
                .push_str(&format!("<svg:desc>{}</svg:desc>", escape_text(alt)));
        }
        self.out.push_str("</draw:frame>");
    }

    /// A formula's frame, its MathML object `mathml` packaged.
    fn formula(&mut self, mathml: String, tex: &str) {
        self.formulas.push(mathml);
        self.frames += 1;
        self.out.push_str(&format!(
            "<draw:frame draw:style-name=\"{FORMULA_FRAME}\" draw:name=\"Object{}\" text:anchor-type=\"as-char\" draw:z-index=\"0\">\
             <draw:object xlink:href=\"./{}\" xlink:type=\"simple\" xlink:show=\"embed\" xlink:actuate=\"onLoad\"/>\
             <svg:desc>{}</svg:desc></draw:frame>",
            self.frames,
            escape_attr(&package::formula_dir(self.formulas.len())),
            escape_text(tex)
        ));
    }

    /// A note at its first reference, a reference to it after; a note
    /// first referred to in another follows that one, as a note can't
    /// hold another. They're numbered as [`Footnotes`] numbers them, after
    /// those on the title and authors.
    fn footnote_ref(&mut self, label: &str) {
        let Some(n) = self.notes.number(label) else {
            escape_text_into(&mut self.out, &format!("[^{label}]"));
            return;
        };
        if self.note_written[n - 1] {
            self.note_ref(n);
            return;
        }
        self.note_written[n - 1] = true;
        if let Some(deferred) = &mut self.deferred {
            deferred.push(n);
            self.lost.notes_in_notes += 1;
            self.note_ref(n);
            return;
        }
        // The note, then those first referred to in it, each followed by
        // its own: in the order they're numbered. A stack rather than
        // recursion, so a long chain of notes can't run out of it.
        let mut stack = vec![n];
        while let Some(n) = stack.pop() {
            let body = std::mem::take(&mut self.note_bodies[n - 1]);
            let inner = self.note(&note_id(n), self.meta_note_count + n, &body, Some(n));
            stack.extend(inner.into_iter().rev());
        }
    }

    /// A reference to note `n`, written elsewhere, showing its number.
    fn note_ref(&mut self, n: usize) {
        self.out.push_str(&format!(
            "<text:span text:style-name=\"{NOTE_ANCHOR}\"><text:note-ref text:note-class=\"footnote\" \
             text:reference-format=\"text\" text:ref-name=\"{}\">{}</text:note-ref></text:span>",
            note_id(n),
            self.meta_note_count + n
        ));
    }

    /// A note numbered `shown`, whose headings are in `part` (see
    /// [`DocumentIds`]). Returns the notes first referred to in it.
    fn note(&mut self, id: &str, shown: usize, body: &[Block], part: Option<usize>) -> Vec<usize> {
        self.out.push_str(&format!(
            "<text:note text:id=\"{id}\" text:note-class=\"footnote\">\
             <text:note-citation>{shown}</text:note-citation><text:note-body>"
        ));
        let ctx = std::mem::replace(
            &mut self.ctx,
            Ctx {
                text: FOOTNOTE,
                note: true,
                quotes: 0,
                link: false,
                image_width: self.page.text_width(),
            },
        );
        let lists = std::mem::take(&mut self.lists);
        let bookmarks = std::mem::take(&mut self.pending_bookmarks);
        let outer_part = std::mem::replace(&mut self.part, part);
        let outer_deferred = self.deferred.replace(Vec::new());
        let start = self.out.len();
        self.blocks(body);
        // The note shows even with nothing in it, and keeps its anchors.
        if self.out.len() == start || !self.pending_bookmarks.is_empty() {
            self.paragraph(FOOTNOTE, |_| {});
        }
        let inner = std::mem::replace(&mut self.deferred, outer_deferred).unwrap_or_default();
        self.part = outer_part;
        self.pending_bookmarks = bookmarks;
        self.lists = lists;
        self.ctx = ctx;
        self.out.push_str("</text:note-body></text:note>");
        inner
    }
}

/// The `text:id` of note `n`.
fn note_id(n: usize) -> String {
    format!("ftn{n}")
}

/// Where a link to `url` goes, as ODF writes it: relative paths are
/// relative to the file as if it were a folder (the package unzipped where
/// it is), so a file beside it is `../name`.
fn href(url: &str) -> Cow<'_, str> {
    // A Windows drive (`C:\`) reads as a scheme: its path is absolute too.
    let has_scheme = url.split_once(':').is_some_and(|(scheme, _)| {
        scheme.starts_with(|c: char| c.is_ascii_alphabetic())
            && scheme
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '-' | '.'))
    });
    if url.is_empty() || has_scheme || url.starts_with(['#', '/', '\\']) {
        Cow::Borrowed(url)
    } else {
        Cow::Owned(format!("../{url}"))
    }
}

/// A picture's frame size in cm: its pixels at 96 to the inch (as
/// browsers show them), scaled down to `max_width` and `max_height`.
fn frame_size(picture: &Picture, max_width: f64, max_height: f64) -> (f64, f64) {
    let px = 2.54 / 96.0;
    let (width, height) = (
        f64::from(picture.width.max(1)) * px,
        f64::from(picture.height.max(1)) * px,
    );
    let scale = (max_width / width).min(max_height / height).min(1.0);
    (width * scale, height * scale)
}

/// `text` with its spaces, tabs and line breaks kept: ODF collapses runs
/// of white space, as HTML does, so they're written as elements. A run's
/// first space is a space where a character comes before it in `text`;
/// what comes before `text` isn't known, so one starting it is an element.
fn push_preserved(out: &mut String, text: &str) {
    let mut spaces = 0usize;
    // Whether a space here would follow white space, or start `text`.
    let mut after_space = true;
    let flush = |out: &mut String, spaces: &mut usize, after_space: bool| {
        let mut run = std::mem::take(spaces);
        if run == 0 {
            return;
        }
        if !after_space {
            out.push(' ');
            run -= 1;
        }
        match run {
            0 => {}
            1 => out.push_str("<text:s/>"),
            n => out.push_str(&format!("<text:s text:c=\"{n}\"/>")),
        }
    };
    let mut buf = [0u8; 4];
    for c in text.chars() {
        if c == ' ' {
            spaces += 1;
            continue;
        }
        flush(out, &mut spaces, after_space);
        match c {
            '\t' => out.push_str("<text:tab/>"),
            '\n' => out.push_str("<text:line-break/>"),
            '\r' => continue,
            c => escape_text_into(out, c.encode_utf8(&mut buf)),
        }
        after_space = matches!(c, '\t' | '\n');
    }
    flush(out, &mut spaces, after_space);
}

#[cfg(test)]
#[test]
fn deeply_nested_quotes_do_not_underflow_and_reset_quote_depth() {
    let mut inner = Block::Paragraph(vec![Inline::Text("deep".into())]);
    for _ in 0..256 {
        inner = Block::Quote(vec![inner]);
    }
    let doc = Document {
        meta: Default::default(),
        blocks: vec![inner, Block::Paragraph(vec![Inline::Text("after".into())])],
    };
    let mut w = Writer::new(
        &doc,
        Path::new("."),
        Page::for_paper(typst::default_paper()),
    );
    w.blocks(&doc.blocks);
    assert_eq!(w.ctx.quotes, 0);
    assert!(
        w.out.contains(&format!(
            "<text:p text:style-name=\"{TEXT_BODY}\">after</text:p>"
        )),
        "{}",
        w.out
    );
}

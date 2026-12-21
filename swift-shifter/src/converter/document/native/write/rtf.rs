//! [`Document`] → RTF, for word processors: Word, LibreOffice, WordPad and
//! TextEdit. Headings carry outline levels and Word's heading styles, lists
//! are real lists (`\listtable`) with their markers also written out for
//! readers that don't number them, links are `HYPERLINK` fields, notes are
//! footnotes, and PNG and JPEG images are embedded (other rasters as PNG).
//! RTF has no math: formulas are written as their TeX, in a monospace font.

use std::collections::{BTreeSet, HashMap, HashSet};
use std::io::Cursor;
use std::path::Path;

use base64::Engine;
use unicode_width::UnicodeWidthStr;

use super::{DocumentIds, Footnotes, lone_anchor, meta_notes_in_text};
use crate::converter::document::native::ast::{
    Align, Block, Document, Inline, List, Meta, RawFormat, Table, inline_text,
};
use crate::converter::document::native::{Warning, local_path, read, typst};

/// Render `doc` as RTF, its images read from `base_dir`. Also returns
/// what the file couldn't hold.
pub fn write(doc: &Document, base_dir: &Path) -> Result<(Vec<u8>, Vec<Warning>), String> {
    let (rtf, lost) = write_on(doc, base_dir, Paper::local());
    Ok((rtf.into_bytes(), lost))
}

/// [`write`], on `paper`.
fn write_on(doc: &Document, base_dir: &Path, paper: Paper) -> (String, Vec<Warning>) {
    // The title block shows the title and authors but marks no notes on
    // them: they're referred to from the text instead.
    let doc = &*meta_notes_in_text(doc);
    let mut w = Writer::new(doc, base_dir, paper);
    let ctx = Ctx::body(paper.text_width());
    // A document that opens with its title has its title block, but for
    // the title, after it.
    let opens_with_title = matches!(
        doc.blocks.first(),
        Some(Block::Heading { content, .. }) if Some(inline_text(content)) == doc.meta.title
    );
    let blocks = match doc.blocks.split_first() {
        Some((title, rest)) if opens_with_title => {
            w.block(title, ctx);
            rest
        }
        _ => &doc.blocks[..],
    };
    w.title_block(&doc.meta, !opens_with_title);
    w.blocks(blocks, ctx);
    let lost = w.lost.warnings();
    (w.finish(doc), lost)
}

/// One inch, in twips (1/1440 inch), RTF's unit of length.
const INCH: i32 = 1440;
/// The page's margin on every side.
const MARGIN: i32 = INCH;
/// How far a quote is indented.
const QUOTE_INDENT: i32 = INCH / 2;
/// How far each level of list is indented, its marker hanging in it.
const LIST_INDENT: i32 = INCH / 4;
/// The narrowest a line gets, however deep it's indented.
const MIN_LINE_WIDTH: i32 = INCH;
/// An image's pixel, at 96 pixels an inch, as browsers show images.
const TWIPS_PER_PIXEL: f64 = 15.0;

/// The size of notes' text and of code blocks, 10 pt (RTF's sizes are in
/// half points); other text is 12 pt, RTF's default.
const NOTE_SIZE: &str = "\\fs20";
const CODE_SIZE: &str = "\\fs20";
/// Heading sizes by level, in half points.
const HEADING_SIZES: [u8; 6] = [36, 32, 28, 26, 24, 24];

/// Space between a cell's text and its borders, on each side.
const CELL_GAP: i32 = 108;
/// A thin line on every side of a cell.
const CELL_BORDERS: &str = "\\clbrdrt\\brdrs\\brdrw10\\clbrdrl\\brdrs\\brdrw10\\clbrdrb\\brdrs\\brdrw10\\clbrdrr\\brdrs\\brdrw10";
/// About the width of a character of 12 pt text, for sizing columns.
const TWIPS_PER_CHAR: i32 = 120;
/// The fewest and most characters a column is sized for: wider text wraps.
const COLUMN_CHARS: (usize, usize) = (3, 40);

/// List markers by level, as the `\listtable` gives them.
const BULLETS: [char; 3] = ['\u{2022}', '\u{25E6}', '\u{25AA}'];
/// The marker of a task-list item, done and not done.
const TASK_DONE: &str = "\u{2612} ";
const TASK_OPEN: &str = "\u{2610} ";

/// A paper size, in twips.
#[derive(Debug, Clone, Copy)]
struct Paper {
    width: i32,
    height: i32,
}

const A4: Paper = Paper {
    width: 11906,
    height: 16838,
};
const LETTER: Paper = Paper {
    width: 12240,
    height: 15840,
};

impl Paper {
    /// The paper PDF output is set on too: Letter where that's the custom,
    /// A4 elsewhere.
    fn local() -> Self {
        match typst::default_paper() {
            "us-letter" => LETTER,
            _ => A4,
        }
    }

    fn text_width(self) -> i32 {
        self.width - 2 * MARGIN
    }

    fn text_height(self) -> i32 {
        self.height - 2 * MARGIN
    }
}

/// Where a block is written.
#[derive(Debug, Clone, Copy)]
struct Ctx {
    /// Its left indent.
    indent: i32,
    /// The width of its lines, which images are scaled down to.
    width: i32,
    /// How many lists it's in.
    depth: usize,
    /// In a note's text, which is set smaller.
    note: bool,
    /// In an item of a tight list, whose paragraphs aren't spaced apart.
    tight: bool,
    /// In a tight item, whether what's written ends the outermost tight
    /// list there: its last paragraph is spaced from what follows.
    close: bool,
}

impl Ctx {
    fn body(width: i32) -> Self {
        Ctx {
            indent: 0,
            width,
            depth: 0,
            note: false,
            tight: false,
            close: false,
        }
    }

    /// Indented `by` more, as far as that leaves a line to write on.
    fn indented(self, by: i32) -> Self {
        let by = by.min(self.width - MIN_LINE_WIDTH).max(0);
        Ctx {
            indent: self.indent + by,
            width: self.width - by,
            ..self
        }
    }

    /// The space after a paragraph here: none between a tight list's
    /// items, a little between a note's paragraphs.
    fn spacing(self) -> &'static str {
        if self.tight && !self.close {
            "\\sa0"
        } else if self.note {
            "\\sa60"
        } else {
            "\\sa180"
        }
    }
}

struct Writer<'a> {
    out: String,
    base_dir: &'a Path,
    paper: Paper,
    notes: Footnotes,
    /// Body of note `n` at index `n - 1`, until it's written.
    note_bodies: Vec<Vec<Block>>,
    /// The notes referred to so far: a later reference shows the number.
    referenced: HashSet<usize>,
    /// The notes first referred to in a note's text, which can't hold
    /// another: their texts follow the note's (see [`Writer::footnote`]).
    pending: BTreeSet<usize>,
    /// The note whose text is being written (see [`DocumentIds::next`]),
    /// 0 for the main text.
    part: usize,
    ids: DocumentIds,
    /// Writing blocks read out of raw HTML, whose headings are in no part.
    in_raw: bool,
    /// The `\listtable`'s lists: list `n` (`\lsN`) at index `n - 1`.
    lists: Vec<String>,
    /// The images read so far, by their URL.
    pictures: HashMap<String, Result<Picture, Unembedded>>,
    lost: Lost,
}

impl<'a> Writer<'a> {
    fn new(doc: &Document, base_dir: &'a Path, paper: Paper) -> Self {
        let (notes, note_bodies) = Footnotes::collect(doc);
        Writer {
            out: String::new(),
            base_dir,
            paper,
            ids: DocumentIds::new(&doc.blocks, &note_bodies),
            notes,
            note_bodies,
            referenced: HashSet::new(),
            pending: BTreeSet::new(),
            part: 0,
            in_raw: false,
            lists: Vec::new(),
            pictures: HashMap::new(),
            lost: Lost::default(),
        }
    }

    /// The whole file: its header, then the body written so far.
    fn finish(self, doc: &Document) -> String {
        let mut rtf = String::from("{\\rtf1\\ansi\\ansicpg1252\\deff0\\uc1\n");
        let cjk = CjkFont::for_lang(doc.effective_lang().as_deref());
        rtf.push_str(&format!(
            "{{\\fonttbl{{\\f0\\froman\\fcharset0\\fprq2 Times New Roman;}}\
             {{\\f1\\fmodern\\fcharset0\\fprq1 Courier New;}}\
             {{\\f2\\fnil\\fcharset{}\\fprq2 {}{{\\*\\falt {}}};}}}}\n",
            cjk.charset, cjk.name, cjk.alternative
        ));
        // Color 1 is links'.
        rtf.push_str("{\\colortbl;\\red5\\green99\\blue193;}\n");
        rtf.push_str("{\\stylesheet{\\s0\\snext0\\sa180 Normal;}");
        for level in 1..=6 {
            rtf.push_str(&format!(
                "{{{}\\sbasedon0\\snext0 heading {level};}}",
                heading_style(level)
            ));
        }
        rtf.push_str("}\n");
        if !self.lists.is_empty() {
            rtf.push_str("{\\*\\listtable\n");
            for list in &self.lists {
                rtf.push_str(list);
                rtf.push('\n');
            }
            rtf.push_str("}\n{\\*\\listoverridetable");
            for n in 1..=self.lists.len() {
                rtf.push_str(&format!(
                    "{{\\listoverride\\listid{n}\\listoverridecount0\\ls{n}}}"
                ));
            }
            rtf.push_str("}\n");
        }
        rtf.push_str(&info(&doc.meta));
        rtf.push_str(&format!(
            "\\paperw{}\\paperh{}\\margl{MARGIN}\\margr{MARGIN}\\margt{MARGIN}\\margb{MARGIN}\
             \\widowctrl\\ftnbj\\fet0\n",
            self.paper.width, self.paper.height
        ));
        rtf.push_str(&self.out);
        rtf.push_str("}\n");
        rtf
    }

    /// The title, the authors and the date, centered, before the text.
    fn title_block(&mut self, meta: &Meta, with_title: bool) {
        let ctx = Ctx::body(self.paper.text_width());
        let lines: Vec<&String> = meta.authors.iter().chain(&meta.date).collect();
        if let Some(title) = meta.title.as_ref().filter(|_| with_title) {
            let spacing = if lines.is_empty() {
                "\\sa240"
            } else {
                "\\sa180"
            };
            self.start_paragraph(ctx, &format!("\\qc\\keepn{spacing}\\b\\fs40"));
            push_text(&mut self.out, title, true);
            self.end_paragraph();
        }
        for (i, line) in lines.iter().enumerate() {
            let spacing = if i + 1 == lines.len() {
                "\\sa240"
            } else {
                "\\sa60"
            };
            self.start_paragraph(ctx, &format!("\\qc\\keepn{spacing}"));
            push_text(&mut self.out, line, true);
            self.end_paragraph();
        }
    }

    fn blocks(&mut self, blocks: &[Block], ctx: Ctx) {
        let last = blocks.len().saturating_sub(1);
        for (i, block) in blocks.iter().enumerate() {
            self.block(
                block,
                Ctx {
                    close: ctx.close && i == last,
                    ..ctx
                },
            );
        }
    }

    fn block(&mut self, block: &Block, ctx: Ctx) {
        match block {
            Block::Heading { level, content } => self.heading(*level, content, ctx),
            Block::Paragraph(content) => {
                self.start_paragraph(ctx, ctx.spacing());
                self.inlines(content, ctx);
                self.end_paragraph();
            }
            Block::Quote(children) => self.blocks(children, ctx.indented(QUOTE_INDENT)),
            Block::List(list) => self.list(list, ctx),
            Block::Code { code, .. } => {
                self.start_paragraph(ctx, &format!("{}\\f1{CODE_SIZE}", ctx.spacing()));
                self.lines(code.trim_end_matches('\n'));
                self.end_paragraph();
            }
            Block::Math(tex) if tex.trim().is_empty() => {}
            Block::Math(tex) => {
                self.lost.formulas += 1;
                self.start_paragraph(ctx, &format!("\\qc{}\\f1", ctx.spacing()));
                self.lines(tex.trim());
                self.end_paragraph();
            }
            Block::Table(table) => self.table(table, ctx),
            // A paragraph with a line under it, as Word writes a rule.
            Block::ThematicBreak => {
                self.start_paragraph(
                    ctx,
                    &format!("{}\\brdrb\\brdrs\\brdrw10\\brsp20", ctx.spacing()),
                );
                self.end_paragraph();
            }
            // Written at their first reference.
            Block::FootnoteDefinition { .. } => {}
            // Raw HTML contributes its text (see the plain writer). An empty
            // anchor is where links to its id go.
            Block::Raw {
                format: RawFormat::Html,
                text,
            } if let Some(id) = lone_anchor(text) => self.bookmark(&id),
            Block::Raw {
                format: RawFormat::Html,
                text,
            } => {
                let blocks: Vec<Block> = read::html::read_fragment(text)
                    .into_iter()
                    .map(|block| match block {
                        Block::Raw { text, .. } => {
                            Block::Paragraph(vec![Inline::Text(read::html::text_of(&text))])
                        }
                        other => other,
                    })
                    .collect();
                let was_in_raw = std::mem::replace(&mut self.in_raw, true);
                self.blocks(&blocks, ctx);
                self.in_raw = was_in_raw;
            }
        }
    }

    /// Starts a paragraph: `\pard\plain` resets what the paragraph before
    /// set, then come its size in a note, `props`, and `ctx`'s indent.
    fn start_paragraph(&mut self, ctx: Ctx, props: &str) {
        self.out.push_str("\\pard\\plain");
        if ctx.note {
            self.out.push_str(NOTE_SIZE);
        }
        self.out.push_str(props);
        if ctx.indent > 0 {
            self.out.push_str(&format!("\\li{}", ctx.indent));
        }
        self.out.push(' ');
    }

    fn end_paragraph(&mut self) {
        self.out.push_str("\\par\n");
    }

    /// `text`'s lines, joined by line breaks in one paragraph.
    fn lines(&mut self, text: &str) {
        for (i, line) in text.split('\n').enumerate() {
            if i > 0 {
                self.out.push_str("\\line ");
            }
            push_text(&mut self.out, line.trim_end_matches('\r'), true);
        }
    }

    /// A heading in its level's style, marked with a bookmark that links to
    /// its id reach.
    fn heading(&mut self, level: u8, content: &[Inline], ctx: Ctx) {
        let level = level.clamp(1, 6);
        let id = if self.in_raw {
            self.ids.extra(content)
        } else {
            self.ids.next(self.part, content)
        };
        self.start_paragraph(ctx, &heading_style(level));
        self.bookmark(&id);
        self.inlines(content, ctx);
        self.end_paragraph();
    }

    /// Where links to `id` go.
    fn bookmark(&mut self, id: &str) {
        let name = bookmark_name(id);
        self.out
            .push_str(&format!("{{\\*\\bkmkstart {name}}}{{\\*\\bkmkend {name}}}"));
    }

    /// A list of its own in the `\listtable`, at its depth's level, so
    /// readers nest it and number it from its start. Each item's marker is
    /// also written out (`\listtext`), for readers that don't number lists.
    fn list(&mut self, list: &List, ctx: Ctx) {
        let level = ctx.depth.min(8);
        let item_ctx = Ctx {
            depth: ctx.depth + 1,
            tight: list.tight,
            ..ctx.indented(LIST_INDENT)
        };
        let ls = self.define_list(list.start, level, item_ctx.indent);
        // A list in a tight item ends where its outer list does, if at all.
        let closes = !ctx.tight || ctx.close;
        let last = list.items.len().saturating_sub(1);
        let mut number = list.start.unwrap_or(1);
        for (i, item) in list.items.iter().enumerate() {
            let item_ctx = Ctx {
                close: closes && i == last,
                ..item_ctx
            };
            let marker = match list.start {
                Some(_) => format!("{number}."),
                None => BULLETS[level % BULLETS.len()].to_string(),
            };
            number = number.saturating_add(1);
            let (first, rest) = match item.content.split_first() {
                Some((Block::Paragraph(content), rest)) => (Some(content), rest),
                _ => (None, &item.content[..]),
            };
            let first_ctx = Ctx {
                close: item_ctx.close && rest.is_empty(),
                ..item_ctx
            };
            self.start_paragraph(
                first_ctx,
                &format!(
                    "\\ls{ls}\\ilvl{level}\\fi-{LIST_INDENT}{}",
                    first_ctx.spacing()
                ),
            );
            self.out.push_str("{\\listtext\\pard\\plain");
            if ctx.note {
                self.out.push_str(NOTE_SIZE);
            }
            self.out.push(' ');
            push_text(&mut self.out, &marker, false);
            self.out.push_str("\\tab}");
            match item.task {
                Some(true) => push_text(&mut self.out, TASK_DONE, false),
                Some(false) => push_text(&mut self.out, TASK_OPEN, false),
                None => {}
            }
            if let Some(content) = first {
                self.inlines(content, first_ctx);
            }
            self.end_paragraph();
            self.blocks(rest, item_ctx);
        }
    }

    /// Adds a list numbered from `start` (bulleted for `None`) whose level
    /// `level` is indented to `indent`, and returns its number. RTF's
    /// lists have nine levels; the others are bulleted.
    fn define_list(&mut self, start: Option<u64>, level: usize, indent: i32) -> usize {
        let n = self.lists.len() + 1;
        let mut list = format!("{{\\list\\listtemplateid{n}\\listhybrid");
        for k in 0..9 {
            list.push_str(&if k == level {
                list_level(k, start, indent)
            } else {
                list_level(k, None, LIST_INDENT * (k as i32 + 1))
            });
        }
        list.push_str(&format!("\\listid{n}}}"));
        self.lists.push(list);
        n
    }

    /// A table as wide as its text needs, up to the line, with a thin line
    /// around every cell and its header row repeated on each page.
    fn table(&mut self, table: &Table, ctx: Ctx) {
        let cols = table
            .header
            .len()
            .max(table.rows.iter().map(Vec::len).max().unwrap_or(0));
        if cols == 0 {
            return;
        }
        let widths = self.column_widths(table, cols, ctx.width);
        let header = (!table.header.is_empty()).then_some((&table.header, true));
        let rows = table.rows.iter().map(|row| (row, false));
        for (row, is_header) in header.into_iter().chain(rows) {
            // The cells' text lines up with the text around the table.
            let left = ctx.indent - CELL_GAP;
            self.out
                .push_str(&format!("\\trowd\\trgaph{CELL_GAP}\\trleft{left}"));
            if is_header {
                self.out.push_str("\\trhdr");
            }
            let mut right = left;
            for width in &widths {
                right += width;
                self.out.push_str(&format!("{CELL_BORDERS}\\cellx{right}"));
            }
            self.out.push('\n');
            for (i, width) in widths.iter().enumerate() {
                self.out.push_str("\\pard\\plain\\intbl");
                if ctx.note {
                    self.out.push_str(NOTE_SIZE);
                }
                self.out.push_str(
                    match table.align.get(i).copied().unwrap_or(Align::Default) {
                        Align::Default | Align::Left => "\\ql",
                        Align::Center => "\\qc",
                        Align::Right => "\\qr",
                    },
                );
                if is_header {
                    self.out.push_str("\\b");
                }
                self.out.push(' ');
                if let Some(cell) = row.get(i) {
                    let cell_ctx = Ctx {
                        width: width - 2 * CELL_GAP,
                        ..ctx
                    };
                    self.inlines(cell, cell_ctx);
                }
                self.out.push_str("\\cell\n");
            }
            self.out.push_str("\\row\n");
        }
        // Word joins tables that meet: a small paragraph keeps them apart,
        // and spaces the table from what follows.
        self.start_paragraph(ctx, &format!("{}\\fs12", ctx.spacing()));
        self.end_paragraph();
    }

    /// Each column as wide as its widest cell: its text, within
    /// [`COLUMN_CHARS`], beside its images. All are scaled down to fit in
    /// `available` if they don't.
    fn column_widths(&mut self, table: &Table, cols: usize, available: i32) -> Vec<i32> {
        let (fewest, most) = COLUMN_CHARS;
        let mut natural = vec![0; cols];
        for row in std::iter::once(&table.header).chain(&table.rows) {
            for (cell, width) in row.iter().zip(natural.iter_mut()) {
                let mut extent = Extent::default();
                self.measure(cell, available, &mut extent);
                let chars = extent.chars.clamp(fewest, most) as i32;
                let cell_width = chars * TWIPS_PER_CHAR + extent.images + 2 * CELL_GAP;
                *width = cell_width.min(available).max(*width);
            }
        }
        // A column no cell reaches is as narrow as an empty cell.
        let narrowest = fewest as i32 * TWIPS_PER_CHAR + 2 * CELL_GAP;
        natural
            .iter_mut()
            .for_each(|width| *width = (*width).max(narrowest));
        let total: i32 = natural.iter().sum();
        if total <= available {
            return natural;
        }
        let narrowest = 2 * CELL_GAP + TWIPS_PER_CHAR;
        natural
            .iter()
            .map(|width| (i64::from(*width) * i64::from(available) / i64::from(total)) as i32)
            .map(|width| width.max(narrowest))
            .collect()
    }

    /// Adds what `inlines` show to `extent`: the characters of their text
    /// and of the images that become it, and the width of the others,
    /// each at most `available`.
    fn measure(&mut self, inlines: &[Inline], available: i32, extent: &mut Extent) {
        for inline in inlines {
            match inline {
                Inline::Text(text) | Inline::Code(text) | Inline::Math(text) => {
                    extent.chars += text.width();
                }
                Inline::Emph(c)
                | Inline::Strong(c)
                | Inline::Strikethrough(c)
                | Inline::Superscript(c)
                | Inline::Subscript(c)
                | Inline::Link { content: c, .. } => self.measure(c, available, extent),
                Inline::Image { url, alt, .. } => {
                    self.read_picture(url);
                    match &self.pictures[url] {
                        Ok(picture) => {
                            let max = (available, self.paper.text_height());
                            extent.images += picture_size(picture.width, picture.height, max).0;
                        }
                        // `[alt]`
                        Err(_) => extent.chars += alt.width().max("image".len()) + 2,
                    }
                }
                Inline::FootnoteRef(_) | Inline::LineBreak | Inline::SoftBreak => extent.chars += 1,
                Inline::Raw { text, .. } => extent.chars += read::html::text_of(text).width(),
            }
        }
    }

    fn inlines(&mut self, inlines: &[Inline], ctx: Ctx) {
        for inline in inlines {
            self.inline(inline, ctx);
        }
    }

    fn inline(&mut self, inline: &Inline, ctx: Ctx) {
        match inline {
            Inline::Text(text) => push_text(&mut self.out, text, true),
            Inline::Emph(c) => self.styled("\\i", c, ctx),
            Inline::Strong(c) => self.styled("\\b", c, ctx),
            Inline::Strikethrough(c) => self.styled("\\strike", c, ctx),
            Inline::Superscript(c) => self.styled("\\super", c, ctx),
            Inline::Subscript(c) => self.styled("\\sub", c, ctx),
            Inline::Code(code) => self.monospace(code),
            Inline::Math(tex) => {
                self.lost.formulas += 1;
                self.monospace(tex.trim());
            }
            Inline::Link { url, content, .. } => self.link(url, content, ctx),
            Inline::Image { url, alt, .. } => self.image(url, alt, ctx),
            Inline::FootnoteRef(label) => self.footnote_ref(label),
            Inline::LineBreak => self.out.push_str("\\line "),
            Inline::SoftBreak => self.out.push(' '),
            // An anchor's opening tag, as text has one, is where links to
            // its id go.
            Inline::Raw { text, .. } => match lone_anchor(&format!("{text}</a>")) {
                Some(id) => self.bookmark(&id),
                None => push_text(&mut self.out, &read::html::text_of(text), true),
            },
        }
    }

    fn styled(&mut self, style: &str, content: &[Inline], ctx: Ctx) {
        self.out.push('{');
        self.out.push_str(style);
        self.out.push(' ');
        self.inlines(content, ctx);
        self.out.push('}');
    }

    fn monospace(&mut self, text: &str) {
        self.out.push_str("{\\f1 ");
        push_text(&mut self.out, text, true);
        self.out.push('}');
    }

    /// A `HYPERLINK` field: to a bookmark for `#id` (see
    /// [`Writer::bookmark`]), to the URL otherwise. It has no tip (`\o`):
    /// TextEdit would take the switch to be part of the URL.
    fn link(&mut self, url: &str, content: &[Inline], ctx: Ctx) {
        let instruction = match url.strip_prefix('#') {
            Some(id) => format!("HYPERLINK \\l \"{}\"", bookmark_name(id)),
            None => format!("HYPERLINK \"{}\"", field_url(url)),
        };
        self.out.push_str("{\\field{\\*\\fldinst{");
        push_text(&mut self.out, &instruction, false);
        self.out.push_str("}}{\\fldrslt{\\ul\\cf1 ");
        if content.is_empty() {
            push_text(&mut self.out, url, true);
        } else {
            self.inlines(content, ctx);
        }
        self.out.push_str("}}}");
    }

    /// The image embedded, scaled down to fit the line and the page, or
    /// its alt text where it can't be.
    fn image(&mut self, url: &str, alt: &str, ctx: Ctx) {
        self.read_picture(url);
        match &self.pictures[url] {
            Ok(picture) => push_picture(
                &mut self.out,
                picture,
                alt,
                (ctx.width, self.paper.text_height()),
            ),
            Err(why) => {
                self.lost.count(*why);
                let alt = if alt.is_empty() { "image" } else { alt };
                push_text(&mut self.out, &format!("[{alt}]"), true);
            }
        }
    }

    /// Reads the image at `url` into [`Writer::pictures`], unless it's
    /// been read.
    fn read_picture(&mut self, url: &str) {
        if !self.pictures.contains_key(url) {
            let picture = load_picture(url, self.base_dir);
            self.pictures.insert(url.to_string(), picture);
        }
    }

    /// A note's mark, with its text where it's the first reference to it
    /// (see [`Writer::footnote`]); later references show its number.
    fn footnote_ref(&mut self, label: &str) {
        let Some(n) = self.notes.number(label) else {
            push_text(&mut self.out, &format!("[^{label}]"), true);
            return;
        };
        if !self.referenced.insert(n) {
            self.out.push_str(&format!("{{\\super {n}}}"));
        } else if self.part != 0 {
            // See [`Writer::footnote`].
            self.out.push_str(&format!("{{\\super {n}}}"));
            self.pending.insert(n);
        } else {
            self.out.push_str("{\\super\\chftn}");
            self.footnote(n);
            while let Some(inner) = self.pending.pop_first() {
                self.out.push_str("{\\super\\v\\chftn}");
                self.footnote(inner);
            }
        }
    }

    /// Note `n`'s text, a footnote (`\footnote`) at its mark, which Word
    /// numbers (`\chftn`) in the order the notes come in. A note can't hold
    /// another, so a note first referred to in a note is marked there by
    /// its number, and its text follows that note's, its own mark hidden:
    /// the notes come in the order typst numbers them (see [`Footnotes`]),
    /// each note's right after the one it's in.
    fn footnote(&mut self, n: usize) {
        let body = std::mem::take(&mut self.note_bodies[n - 1]);
        let part = std::mem::replace(&mut self.part, n);
        let ctx = Ctx {
            note: true,
            ..Ctx::body(self.paper.text_width())
        };
        self.out.push_str("{\\footnote");
        // The note's number starts its first paragraph.
        self.start_paragraph(ctx, ctx.spacing());
        self.out.push_str("{\\super\\chftn} ");
        let rest = match body.split_first() {
            Some((Block::Paragraph(content), rest)) => {
                self.inlines(content, ctx);
                rest
            }
            _ => &body[..],
        };
        self.end_paragraph();
        self.blocks(rest, ctx);
        // The note ends with its group: a last `\par` would give it an
        // empty paragraph.
        if self.out.ends_with("\\par\n") {
            self.out.truncate(self.out.len() - "\\par\n".len());
        }
        self.out.push('}');
        self.part = part;
    }
}

/// A heading's paragraph style: the stylesheet's `heading N`, its outline
/// level (Word's navigation pane), kept with the paragraph after it.
fn heading_style(level: u8) -> String {
    format!(
        "\\s{level}\\keepn\\sb240\\sa120\\outlinelevel{}\\b\\fs{}",
        level - 1,
        HEADING_SIZES[usize::from(level - 1)]
    )
}

/// The `\info` group: the title, the authors and the description, which
/// word processors show as the file's properties.
fn info(meta: &Meta) -> String {
    let mut fields = String::new();
    let mut field = |name: &str, text: &str| {
        fields.push_str(&format!("{{\\{name} "));
        push_text(&mut fields, text, false);
        fields.push('}');
    };
    if let Some(title) = &meta.title {
        field("title", title);
    }
    if !meta.authors.is_empty() {
        field("author", &meta.authors.join(", "));
    }
    if let Some(description) = &meta.description {
        field("doccomm", description);
    }
    if fields.is_empty() {
        String::new()
    } else {
        format!("{{\\info{fields}}}\n")
    }
}

/// Level `level` of a `\listtable` list, numbered from `start` (bulleted
/// for `None`), its text indented to `indent` with the marker hanging.
fn list_level(level: usize, start: Option<u64>, indent: i32) -> String {
    // `\leveltext` is the marker's length, then its characters, `\'0N`
    // standing for level N's number.
    let (format, start, text, numbers) = match start {
        Some(start) => (
            0,
            start.min(i32::MAX as u64),
            format!("\\'02\\'{level:02x}."),
            "\\'01",
        ),
        None => {
            let mut text = String::from("\\'01");
            push_text(
                &mut text,
                &BULLETS[level % BULLETS.len()].to_string(),
                false,
            );
            (23, 1, text, "")
        }
    };
    format!(
        "{{\\listlevel\\levelnfc{format}\\levelnfcn{format}\\leveljc0\\leveljcn0\\levelfollow0\
         \\levelstartat{start}{{\\leveltext{text};}}{{\\levelnumbers{numbers};}}\
         \\fi-{LIST_INDENT}\\li{indent}\\lin{indent}}}"
    )
}

/// How wide a table cell's content is (see [`Writer::measure`]).
#[derive(Debug, Default)]
struct Extent {
    /// Characters of text, a CJK one counting two.
    chars: usize,
    /// The images' width.
    images: i32,
}

/// The fonts for CJK text, by language: serif faces, to go with Times New
/// Roman. Word on Windows and Mac has the first, macOS the alternative
/// (`\falt`); elsewhere readers pick one by the character set.
struct CjkFont {
    name: &'static str,
    charset: u8,
    alternative: &'static str,
}

impl CjkFont {
    fn for_lang(lang: Option<&str>) -> Self {
        let lang = lang.unwrap_or_default().to_ascii_lowercase();
        let traditional = ["hant", "tw", "hk", "mo"]
            .iter()
            .any(|tag| lang.split(['-', '_']).skip(1).any(|part| part == *tag));
        let (name, charset, alternative) = if lang.starts_with("ja") {
            ("MS Mincho", 128, "Hiragino Mincho ProN")
        } else if lang.starts_with("ko") {
            ("Batang", 129, "AppleMyungjo")
        } else if lang.starts_with("zh") && traditional {
            ("PMingLiU", 136, "Songti TC")
        } else {
            ("SimSun", 134, "Songti SC")
        };
        CjkFont {
            name,
            charset,
            alternative,
        }
    }
}

/// Whether `c` is set in the CJK font (`\f2`): CJK letters, and the
/// punctuation and fullwidth forms that go with them.
fn is_cjk(c: char) -> bool {
    matches!(c,
        '\u{1100}'..='\u{11FF}'     // Hangul Jamo
        | '\u{2E80}'..='\u{2FDF}'   // CJK and Kangxi radicals
        | '\u{3000}'..='\u{303F}'   // CJK symbols and punctuation
        | '\u{3040}'..='\u{30FF}'   // Hiragana, Katakana
        | '\u{3100}'..='\u{31FF}'   // Bopomofo, Hangul compatibility Jamo, …
        | '\u{3200}'..='\u{33FF}'   // Enclosed CJK letters, CJK compatibility
        | '\u{3400}'..='\u{4DBF}'   // CJK Unified Ideographs Extension A
        | '\u{4E00}'..='\u{9FFF}'   // CJK Unified Ideographs
        | '\u{AC00}'..='\u{D7AF}'   // Hangul syllables
        | '\u{F900}'..='\u{FAFF}'   // CJK compatibility ideographs
        | '\u{FE30}'..='\u{FE4F}'   // CJK compatibility forms
        | '\u{FF00}'..='\u{FFEF}'   // Halfwidth and fullwidth forms
        | '\u{20000}'..='\u{3134F}' // CJK Unified Ideographs Extensions B–G
    )
}

/// Appends `text` as RTF text: `\`, `{` and `}` escaped, tabs and line
/// breaks as control words, other control characters dropped, and every
/// character past ASCII as `\uN ?`, its UTF-16 code units as RTF's signed
/// 16-bit numbers (two for a character past the BMP), `?` standing in for
/// it where a reader can't read Unicode. The space ends the number, as `?`
/// would by the spec, but pandoc's reader then drops the character after
/// the `?` (`caf\u233?.` loses its `.`). With `cjk_font`, runs of CJK text
/// are set in the CJK font; without, the text holds no group, as a field's
/// instruction or the document's info mustn't.
fn push_text(out: &mut String, text: &str, cjk_font: bool) {
    let mut in_cjk = false;
    for c in text.chars() {
        let cjk = cjk_font && is_cjk(c);
        if cjk != in_cjk {
            out.push_str(if cjk { "{\\f2 " } else { "}" });
            in_cjk = cjk;
        }
        match c {
            '\\' | '{' | '}' => {
                out.push('\\');
                out.push(c);
            }
            '\t' => out.push_str("\\tab "),
            '\n' => out.push_str("\\line "),
            c if c.is_ascii_control() => {}
            c if c.is_ascii() => out.push(c),
            c => {
                for unit in c.encode_utf16(&mut [0; 2]) {
                    out.push_str(&format!("\\u{} ?", *unit as i16));
                }
            }
        }
    }
    if in_cjk {
        out.push('}');
    }
}

/// `url` for a field's quoted argument, which ends at a `"` and where `\`
/// escapes. TextEdit takes no escapes there, so `"` is percent-encoded, and
/// a Windows path's `\` becomes the `/` Windows takes as well.
fn field_url(url: &str) -> String {
    url.replace('"', "%22").replace('\\', "/")
}

/// The bookmark for heading or anchor id `id`. Word takes letters, digits
/// and `_` in a bookmark's name, up to 40 of them: `-` becomes `_`, any
/// other character its code point in hex between `_`s, and a longer name
/// keeps its start and a hash of the id. The leading `_` keeps the
/// bookmarks out of Word's list of the document's own, as Word's for
/// headings are.
fn bookmark_name(id: &str) -> String {
    const MAX: usize = 40;
    let mut name = String::from("_");
    for c in id.chars() {
        match c {
            c if c.is_ascii_alphanumeric() => name.push(c),
            '-' => name.push('_'),
            c => name.push_str(&format!("_{:x}_", u32::from(c))),
        }
    }
    if name.len() > MAX {
        // FNV-1a, for a hash that's the same from run to run.
        let hash = id.bytes().fold(0x811c_9dc5_u32, |hash, byte| {
            (hash ^ u32::from(byte)).wrapping_mul(0x0100_0193)
        });
        name.truncate(MAX - 9);
        name.push_str(&format!("_{hash:08x}"));
    }
    name
}

/// What the file couldn't hold, counted.
#[derive(Debug, Default)]
struct Lost {
    formulas: usize,
    svg: usize,
    remote: usize,
    unreadable: usize,
}

impl Lost {
    fn count(&mut self, why: Unembedded) {
        match why {
            Unembedded::Svg => self.svg += 1,
            Unembedded::Remote => self.remote += 1,
            Unembedded::Unreadable => self.unreadable += 1,
        }
    }

    fn warnings(&self) -> Vec<Warning> {
        [
            (
                self.formulas,
                "formula was written as TeX code",
                "formulas were written as TeX code",
            ),
            (
                self.svg,
                "SVG image became its alt text",
                "SVG images became their alt text",
            ),
            (
                self.remote,
                "remote image became its alt text",
                "remote images became their alt text",
            ),
            (
                self.unreadable,
                "image that couldn't be read became its alt text",
                "images that couldn't be read became their alt text",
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

/// Why an image couldn't be embedded.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Unembedded {
    /// RTF embeds no vector images.
    Svg,
    /// The file has to stand alone, and the conversion downloads nothing.
    Remote,
    /// Missing, or not an image.
    Unreadable,
}

/// An image as RTF embeds it.
#[derive(Debug)]
struct Picture {
    /// `pngblip` or `jpegblip`.
    blip: &'static str,
    /// Its size in pixels.
    width: u32,
    height: u32,
    data: Vec<u8>,
}

/// The image at `url`, a local path (or `file://` URL) resolved from
/// `base`, or a `data:` URL: as it is for PNG and JPEG, converted to PNG
/// for the other raster formats.
fn load_picture(url: &str, base: &Path) -> Result<Picture, Unembedded> {
    let data = if let Some(data_url) = url.strip_prefix("data:") {
        let (header, payload) = data_url.split_once(',').ok_or(Unembedded::Unreadable)?;
        let mut params = header.split(';');
        let media_type = params.next().unwrap_or_default().to_ascii_lowercase();
        if media_type == "image/svg+xml" {
            return Err(Unembedded::Svg);
        }
        if !params.any(|p| p.eq_ignore_ascii_case("base64")) {
            return Err(Unembedded::Unreadable);
        }
        base64::engine::general_purpose::STANDARD
            .decode(payload.trim())
            .map_err(|_| Unembedded::Unreadable)?
    } else if (url.contains("://") && !url.starts_with("file://")) || url.starts_with("//") {
        return Err(Unembedded::Remote);
    } else {
        let path = url.split(['?', '#']).next().unwrap_or_default();
        let ext = Path::new(path)
            .extension()
            .and_then(|ext| ext.to_str())
            .unwrap_or_default();
        if ext.eq_ignore_ascii_case("svg") || ext.eq_ignore_ascii_case("svgz") {
            return Err(Unembedded::Svg);
        }
        let path = local_path(url, base).ok_or(Unembedded::Unreadable)?;
        std::fs::read(path).map_err(|_| Unembedded::Unreadable)?
    };
    picture_of(data)
}

fn picture_of(data: Vec<u8>) -> Result<Picture, Unembedded> {
    let blip = match ::image::guess_format(&data) {
        Ok(::image::ImageFormat::Png) => "pngblip",
        Ok(::image::ImageFormat::Jpeg) => "jpegblip",
        Ok(_) => {
            let image = ::image::load_from_memory(&data).map_err(|_| Unembedded::Unreadable)?;
            let mut png = Vec::new();
            image
                .write_to(&mut Cursor::new(&mut png), ::image::ImageFormat::Png)
                .map_err(|_| Unembedded::Unreadable)?;
            return Ok(Picture {
                blip: "pngblip",
                width: image.width(),
                height: image.height(),
                data: png,
            });
        }
        Err(_) if looks_like_svg(&data) => return Err(Unembedded::Svg),
        Err(_) => return Err(Unembedded::Unreadable),
    };
    let (width, height) = ::image::ImageReader::new(Cursor::new(&data))
        .with_guessed_format()
        .ok()
        .and_then(|reader| reader.into_dimensions().ok())
        .ok_or(Unembedded::Unreadable)?;
    Ok(Picture {
        blip,
        width,
        height,
        data,
    })
}

/// Whether `data` is an SVG image that's named as something else.
fn looks_like_svg(data: &[u8]) -> bool {
    let start = String::from_utf8_lossy(&data[..data.len().min(1024)]);
    let start = start.trim_start_matches('\u{feff}').trim_start();
    start.starts_with("<svg") || (start.starts_with("<?xml") && start.contains("<svg"))
}

/// Appends `picture` (`\pict`), its alt text the description Word shows,
/// at 96 pixels an inch, scaled down to fit `max` (width, height).
fn push_picture(out: &mut String, picture: &Picture, alt: &str, max: (i32, i32)) {
    let (width, height) = picture_size(picture.width, picture.height, max);
    out.push_str("{\\pict");
    if !alt.is_empty() {
        out.push_str("{\\*\\picprop{\\sp{\\sn wzDescription}{\\sv ");
        push_text(out, alt, false);
        out.push_str("}}}");
    }
    out.push_str(&format!(
        "\\{}\\picw{}\\pich{}\\picwgoal{width}\\pichgoal{height}\n",
        picture.blip, picture.width, picture.height
    ));
    const HEX: &[u8; 16] = b"0123456789abcdef";
    for line in picture.data.chunks(64) {
        for byte in line {
            out.push(char::from(HEX[usize::from(byte >> 4)]));
            out.push(char::from(HEX[usize::from(byte & 0xf)]));
        }
        out.push('\n');
    }
    out.push('}');
}

/// An image's size in twips: `width` by `height` pixels at 96 an inch,
/// scaled down to fit `max` (width, height).
fn picture_size(width: u32, height: u32, max: (i32, i32)) -> (i32, i32) {
    let (width, height) = (
        f64::from(width.max(1)) * TWIPS_PER_PIXEL,
        f64::from(height.max(1)) * TWIPS_PER_PIXEL,
    );
    let scale = (f64::from(max.0) / width)
        .min(f64::from(max.1) / height)
        .min(1.0);
    (
        ((width * scale).round() as i32).max(1),
        ((height * scale).round() as i32).max(1),
    )
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;
    use std::process::Command;

    use serde_json::Value;

    use super::*;
    use crate::converter::document::binaries::find_pandoc_binary;
    use crate::converter::document::native::read::markdown;
    use crate::test_tools::installed;

    /// `md` as RTF on A4, its images read from `base`, checked to be
    /// well-formed.
    fn rtf_in(md: &str, base: &Path) -> (String, Vec<Warning>) {
        let (rtf, lost) = write_on(&markdown::read(md), base, A4);
        assert_well_formed(&rtf);
        (rtf, lost)
    }

    /// `md` as RTF, with no images to read.
    fn rtf_of(md: &str) -> String {
        rtf_in(md, Path::new("/nonexistent")).0
    }

    /// The RTF is ASCII, as escaped text is, and one group, every group
    /// in it closed.
    fn assert_well_formed(rtf: &str) {
        assert!(rtf.is_ascii(), "not escaped:\n{rtf}");
        assert!(rtf.starts_with("{\\rtf1\\ansi"), "{rtf}");
        let mut depth = 0;
        let mut chars = rtf.trim_end().char_indices();
        while let Some((i, c)) = chars.next() {
            match c {
                '\\' => {
                    chars.next();
                }
                '{' => depth += 1,
                '}' => {
                    depth -= 1;
                    assert!(
                        depth > 0 || i + 1 == rtf.trim_end().len(),
                        "the file's group closes early, at {i}:\n{rtf}"
                    );
                }
                _ => {}
            }
        }
        assert_eq!(depth, 0, "unclosed group in\n{rtf}");
    }

    fn warning(one: &'static str, many: &'static str, count: usize) -> Warning {
        Warning {
            one,
            many,
            count,
            line: None,
            detail: None,
        }
    }

    #[test]
    fn text_is_escaped_and_written_as_utf16() {
        let mut out = String::new();
        push_text(&mut out, "a\\b{c}\td\u{7}é 中文。 😀\u{FFFD}", true);
        assert_eq!(
            out,
            "a\\\\b\\{c\\}\\tab d\\u233 ? {\\f2 \\u20013 ?\\u25991 ?\\u12290 ?} \
             \\u-10179 ?\\u-8704 ?\\u-3 ?"
        );
        // Where no group may go, CJK text stays in the font around it.
        let mut out = String::new();
        push_text(&mut out, "中", false);
        assert_eq!(out, "\\u20013 ?");
    }

    #[test]
    fn the_header_declares_fonts_metadata_and_the_page() {
        let rtf = rtf_of(
            "---\ntitle: 標題\nauthor:\n  - Ann\n  - Bo\ndescription: About {it}\n---\n\n這是繁體中文的說明文件。\n",
        );
        assert!(
            rtf.contains("{\\f2\\fnil\\fcharset136\\fprq2 PMingLiU{\\*\\falt Songti TC};}"),
            "{rtf}"
        );
        assert!(
            rtf.contains(
                "{\\info{\\title \\u27161 ?\\u-26548 ?}{\\author Ann, Bo}{\\doccomm About \\{it\\}}}"
            ),
            "{rtf}"
        );
        assert!(
            rtf.contains("\\paperw11906\\paperh16838\\margl1440"),
            "{rtf}"
        );
        // The title block, then the text.
        assert!(
            rtf.contains(
                "\\pard\\plain\\qc\\keepn\\sa180\\b\\fs40 {\\f2 \\u27161 ?\\u-26548 ?}\\par\n\
                 \\pard\\plain\\qc\\keepn\\sa60 Ann\\par\n\
                 \\pard\\plain\\qc\\keepn\\sa240 Bo\\par\n\
                 \\pard\\plain\\sa180 {\\f2 "
            ),
            "{rtf}"
        );
    }

    #[test]
    fn cjk_fonts_follow_the_language() {
        let name = |lang: Option<&str>| CjkFont::for_lang(lang).name;
        assert_eq!(name(Some("ja")), "MS Mincho");
        assert_eq!(name(Some("ko-KR")), "Batang");
        assert_eq!(name(Some("zh-Hant")), "PMingLiU");
        assert_eq!(name(Some("zh-TW")), "PMingLiU");
        assert_eq!(name(Some("zh-Hans")), "SimSun");
        assert_eq!(name(Some("zh")), "SimSun");
        assert_eq!(name(None), "SimSun");
    }

    #[test]
    fn a_title_the_text_opens_with_is_written_once() {
        let rtf = rtf_of("---\ntitle: Same\nauthor: Ann\n---\n\n# Same\n\nBody\n");
        assert_eq!(rtf.matches("Same\\par").count(), 1, "{rtf}");
        // The authors follow it.
        assert!(
            rtf.contains("Same\\par\n\\pard\\plain\\qc\\keepn\\sa240 Ann\\par\n"),
            "{rtf}"
        );
    }

    #[test]
    fn headings_have_styles_outline_levels_and_bookmarks_links_reach() {
        let rtf = rtf_of("# One\n\n### Three\n\nSee [one](#one).\n");
        assert!(
            rtf.contains(
                "\\pard\\plain\\s1\\keepn\\sb240\\sa120\\outlinelevel0\\b\\fs36 \
                 {\\*\\bkmkstart _one}{\\*\\bkmkend _one}One\\par"
            ),
            "{rtf}"
        );
        assert!(
            rtf.contains("\\pard\\plain\\s3\\keepn\\sb240\\sa120\\outlinelevel2\\b\\fs28 "),
            "{rtf}"
        );
        assert!(
            rtf.contains(
                "{\\s1\\keepn\\sb240\\sa120\\outlinelevel0\\b\\fs36\\sbasedon0\\snext0 heading 1;}"
            ),
            "{rtf}"
        );
        assert!(
            rtf.contains(
                "{\\field{\\*\\fldinst{HYPERLINK \\\\l \"_one\"}}{\\fldrslt{\\ul\\cf1 one}}}"
            ),
            "{rtf}"
        );
    }

    #[test]
    fn bookmark_names_are_what_word_takes() {
        assert_eq!(bookmark_name("intro"), "_intro");
        assert_eq!(bookmark_name("2-results"), "_2_results");
        assert_eq!(bookmark_name("中文-標題"), "__4e2d__6587___6a19__984c_");
        let long = bookmark_name(&"a".repeat(50));
        assert_eq!(long.len(), 40);
        assert!(long.starts_with("_aaaa"), "{long}");
        assert_ne!(long, bookmark_name(&format!("{}b", "a".repeat(50))));
    }

    #[test]
    fn inline_styles_are_groups() {
        let rtf = rtf_of("*i* **b** ~~s~~ H~2~O x^2^ `a{b}`\\\nnext\n");
        assert!(
            rtf.contains(
                "\\pard\\plain\\sa180 {\\i i} {\\b b} {\\strike s} H{\\sub 2}O x{\\super 2} \
                 {\\f1 a\\{b\\}}\\line next\\par"
            ),
            "{rtf}"
        );
    }

    #[test]
    fn links_are_hyperlink_fields() {
        let doc = Document {
            blocks: vec![Block::Paragraph(vec![
                Inline::Link {
                    url: "https://e.org/a\"b".into(),
                    title: Some("tip".into()),
                    content: vec![Inline::Text("x".into())],
                },
                Inline::Link {
                    url: "C:\\docs\\a.pdf".into(),
                    title: None,
                    content: vec![],
                },
            ])],
            ..Document::default()
        };
        let (rtf, _) = write_on(&doc, Path::new("."), A4);
        assert_well_formed(&rtf);
        assert!(
            rtf.contains(
                "{\\field{\\*\\fldinst{HYPERLINK \"https://e.org/a%22b\"}}{\\fldrslt{\\ul\\cf1 x}}}\
                 {\\field{\\*\\fldinst{HYPERLINK \"C:/docs/a.pdf\"}}{\\fldrslt{\\ul\\cf1 C:\\\\docs\\\\a.pdf}}}"
            ),
            "{rtf}"
        );
    }

    #[test]
    fn lists_are_listtable_lists_with_their_markers_written_out() {
        // A nested list that starts past 1 can't interrupt a paragraph.
        let rtf = rtf_of("- one\n- two\n  1. three\n  2. four\n- [x] done\n\nAfter.\n");
        // A list each, the nested one numbered at level 1.
        assert!(rtf.contains("\\listid1}"), "{rtf}");
        assert!(
            rtf.contains(
                "{\\listlevel\\levelnfc0\\levelnfcn0\\leveljc0\\leveljcn0\\levelfollow0\
                 \\levelstartat1{\\leveltext\\'02\\'01.;}{\\levelnumbers\\'01;}\\fi-360\\li720\\lin720}"
            ),
            "{rtf}"
        );
        assert!(
            rtf.contains(
                "{\\listoverride\\listid1\\listoverridecount0\\ls1}\
                 {\\listoverride\\listid2\\listoverridecount0\\ls2}"
            ),
            "{rtf}"
        );
        // Tight: no space between items, but after the list.
        assert!(
            rtf.contains(
                "\\pard\\plain\\ls1\\ilvl0\\fi-360\\sa0\\li360 {\\listtext\\pard\\plain \\u8226 ?\\tab}one\\par\n\
                 \\pard\\plain\\ls1\\ilvl0\\fi-360\\sa0\\li360 {\\listtext\\pard\\plain \\u8226 ?\\tab}two\\par\n\
                 \\pard\\plain\\ls2\\ilvl1\\fi-360\\sa0\\li720 {\\listtext\\pard\\plain 1.\\tab}three\\par\n\
                 \\pard\\plain\\ls2\\ilvl1\\fi-360\\sa0\\li720 {\\listtext\\pard\\plain 2.\\tab}four\\par\n\
                 \\pard\\plain\\ls1\\ilvl0\\fi-360\\sa180\\li360 {\\listtext\\pard\\plain \\u8226 ?\\tab}\\u9746 ? done\\par\n\
                 \\pard\\plain\\sa180 After.\\par"
            ),
            "{rtf}"
        );
        // Loose: space between items, and the second paragraph of one
        // lines up with its text.
        let rtf = rtf_of("5. a\n\n   more\n\n6. b\n");
        assert!(rtf.contains("\\levelstartat5{"), "{rtf}");
        assert!(
            rtf.contains(
                "\\pard\\plain\\ls1\\ilvl0\\fi-360\\sa180\\li360 {\\listtext\\pard\\plain 5.\\tab}a\\par\n\
                 \\pard\\plain\\sa180\\li360 more\\par\n\
                 \\pard\\plain\\ls1\\ilvl0\\fi-360\\sa180\\li360 {\\listtext\\pard\\plain 6.\\tab}b\\par"
            ),
            "{rtf}"
        );
    }

    #[test]
    fn notes_are_footnotes_in_the_order_typst_numbers_them() {
        // a is 1, c (in a) 2, b 3.
        let rtf = rtf_of(
            "A[^a] B[^b] A again[^a].\n\n[^a]: Note a[^c].\n\n[^b]: Note b.\n\n[^c]: Note c.\n",
        );
        assert!(
            rtf.contains(
                "\\pard\\plain\\sa180 A{\\super\\chftn}\
                 {\\footnote\\pard\\plain\\fs20\\sa60 {\\super\\chftn} Note a{\\super 2}.}\
                 {\\super\\v\\chftn}{\\footnote\\pard\\plain\\fs20\\sa60 {\\super\\chftn} Note c.} \
                 B{\\super\\chftn}{\\footnote\\pard\\plain\\fs20\\sa60 {\\super\\chftn} Note b.} \
                 A again{\\super 1}.\\par"
            ),
            "{rtf}"
        );
        // Each paragraph of a note ends but its last, which the note ends.
        let rtf = rtf_of("X[^n]\n\n[^n]: P1.\n\n    P2.\n");
        assert!(
            rtf.contains(
                "{\\footnote\\pard\\plain\\fs20\\sa60 {\\super\\chftn} P1.\\par\n\
                 \\pard\\plain\\fs20\\sa60 P2.}"
            ),
            "{rtf}"
        );
        // A note that opens with a list has its number in a paragraph of
        // its own.
        let rtf = rtf_of("X[^n]\n\n[^n]: - item\n");
        assert!(
            rtf.contains(
                "{\\footnote\\pard\\plain\\fs20\\sa60 {\\super\\chftn} \\par\n\
                 \\pard\\plain\\fs20\\ls1\\ilvl0\\fi-360\\sa60\\li360 {\\listtext\\pard\\plain\\fs20 \\u8226 ?\\tab}item}"
            ),
            "{rtf}"
        );
    }

    /// The numbers in `\cellxN` of each row.
    fn cell_edges(rtf: &str) -> Vec<Vec<i32>> {
        rtf.lines()
            .filter(|line| line.starts_with("\\trowd"))
            .map(|line| {
                line.split("\\cellx")
                    .skip(1)
                    .map(|n| {
                        let digits = n.find(|c: char| !c.is_ascii_digit()).unwrap_or(n.len());
                        n[..digits].parse().unwrap()
                    })
                    .collect()
            })
            .collect()
    }

    #[test]
    fn tables_are_as_wide_as_their_text_needs_up_to_the_line() {
        let rtf = rtf_of("| a | b |\n|:-:|--:|\n| 1 | 2 |\n\nAfter.\n");
        assert!(
            rtf.contains(&format!(
                "\\trowd\\trgaph108\\trleft-108\\trhdr{CELL_BORDERS}\\cellx468{CELL_BORDERS}\\cellx1044\n\
                 \\pard\\plain\\intbl\\qc\\b a\\cell\n\
                 \\pard\\plain\\intbl\\qr\\b b\\cell\n\
                 \\row\n\
                 \\trowd\\trgaph108\\trleft-108{CELL_BORDERS}\\cellx468{CELL_BORDERS}\\cellx1044\n\
                 \\pard\\plain\\intbl\\qc 1\\cell\n\
                 \\pard\\plain\\intbl\\qr 2\\cell\n\
                 \\row\n\
                 \\pard\\plain\\sa180\\fs12 \\par\n\
                 \\pard\\plain\\sa180 After.\\par"
            )),
            "{rtf}"
        );
        // Long text is scaled down to the line, CJK counting double; rows
        // missing cells get empty ones.
        let long = "word ".repeat(20);
        let rtf = rtf_of(&format!(
            "| x | y | z |\n|---|---|---|\n| {long} | {long} | 中文 |\n| only |\n"
        ));
        let edges = cell_edges(&rtf);
        assert_eq!(edges.len(), 3);
        assert!(edges.iter().all(|row| row == &edges[0]), "{edges:?}");
        let widths: Vec<i32> = std::iter::once(-CELL_GAP)
            .chain(edges[0].iter().copied())
            .collect::<Vec<_>>()
            .windows(2)
            .map(|w| w[1] - w[0])
            .collect();
        assert!(widths.iter().sum::<i32>() <= A4.text_width(), "{widths:?}");
        assert!(
            widths[0] == widths[1] && widths[2] < widths[0],
            "{widths:?}"
        );
        assert_eq!(rtf.matches("\\cell\n").count(), 9, "{rtf}");
        // In a quote, a table is indented with its text.
        let rtf = rtf_of("> | a |\n> |---|\n> | 1 |\n");
        assert!(rtf.contains("\\trleft612"), "{rtf}");
    }

    /// Writes a `width` by `height` image to `path`, in the format its
    /// extension names.
    fn image_file(path: &Path, width: u32, height: u32) {
        ::image::RgbImage::new(width, height).save(path).unwrap();
    }

    #[test]
    fn images_are_embedded_or_become_their_alt_text() {
        let dir = tempfile::tempdir().unwrap();
        image_file(&dir.path().join("a.png"), 200, 100);
        image_file(&dir.path().join("b.jpg"), 200, 100);
        image_file(&dir.path().join("c.bmp"), 4, 4);
        image_file(&dir.path().join("wide.png"), 2000, 100);
        image_file(&dir.path().join("tall.png"), 100, 3000);
        std::fs::write(dir.path().join("d.svg"), "<svg/>").unwrap();
        std::fs::write(dir.path().join("svg.png"), "<svg/>").unwrap();
        std::fs::write(dir.path().join("text.png"), "not an image").unwrap();
        let (rtf, lost) = rtf_in(
            "![a](a.png) ![b](b.jpg) ![c](c.bmp) ![](wide.png) ![](tall.png)\n\n\
             ![d](d.svg) ![](svg.png) ![e](https://e.org/e.png) ![f](missing.png) ![](text.png)\n",
            dir.path(),
        );
        for expected in [
            "{\\pict{\\*\\picprop{\\sp{\\sn wzDescription}{\\sv a}}}\\pngblip\\picw200\\pich100\
             \\picwgoal3000\\pichgoal1500\n89504e47",
            "{\\sv b}}}\\jpegblip\\picw200\\pich100\\picwgoal3000\\pichgoal1500\nffd8",
            "{\\sv c}}}\\pngblip\\picw4\\pich4\\picwgoal60\\pichgoal60\n89504e47",
            // Scaled down to the line, and to the page.
            "{\\pict\\pngblip\\picw2000\\pich100\\picwgoal9026\\pichgoal451\n",
            "{\\pict\\pngblip\\picw100\\pich3000\\picwgoal465\\pichgoal13958\n",
            "[d] [image] [e] [f] [image]\\par",
        ] {
            assert!(rtf.contains(expected), "missing {expected:?} in\n{rtf}");
        }
        assert_eq!(
            lost,
            [
                warning(
                    "SVG image became its alt text",
                    "SVG images became their alt text",
                    2
                ),
                warning(
                    "remote image became its alt text",
                    "remote images became their alt text",
                    1
                ),
                warning(
                    "image that couldn't be read became its alt text",
                    "images that couldn't be read became their alt text",
                    2
                ),
            ]
        );
        // In a table, an image's column is as wide as the image, and an
        // image wider than the line is scaled down to its cell.
        let (rtf, _) = rtf_in("| x | y |\n|---|---|\n| ![](a.png) | b |\n", dir.path());
        assert_eq!(cell_edges(&rtf), [[3468, 4044], [3468, 4044]], "{rtf}");
        assert!(rtf.contains("\\picwgoal3000\\pichgoal1500\n"), "{rtf}");
        let (rtf, _) = rtf_in("| x |\n|---|\n| ![](wide.png) |\n", dir.path());
        assert_eq!(cell_edges(&rtf), [[8918], [8918]], "{rtf}");
        assert!(rtf.contains("\\picwgoal8810\\pichgoal"), "{rtf}");
    }

    #[test]
    fn data_url_images_are_embedded() {
        let mut png = Vec::new();
        ::image::RgbImage::new(2, 2)
            .write_to(&mut Cursor::new(&mut png), ::image::ImageFormat::Png)
            .unwrap();
        let b64 = base64::engine::general_purpose::STANDARD.encode(&png);
        let (rtf, lost) = rtf_in(
            &format!("![a](data:image/png;base64,{b64}) ![b](data:image/svg+xml,%3Csvg%2F%3E)\n"),
            Path::new("."),
        );
        assert!(
            rtf.contains("\\pngblip\\picw2\\pich2\\picwgoal30\\pichgoal30\n"),
            "{rtf}"
        );
        assert!(rtf.contains(" [b]\\par"), "{rtf}");
        assert_eq!(lost.len(), 1);
        assert_eq!(lost[0].count, 1);
        assert_eq!(lost[0].one, "SVG image became its alt text");
    }

    #[test]
    fn formulas_are_written_as_tex_with_a_warning() {
        let (rtf, lost) = rtf_in("Inline $x^{2}$.\n\n$$\n\\int_0^1 f\n$$\n", Path::new("."));
        assert!(rtf.contains("Inline {\\f1 x^\\{2\\}}.\\par"), "{rtf}");
        assert!(
            rtf.contains("\\pard\\plain\\qc\\sa180\\f1 \\\\int_0^1 f\\par"),
            "{rtf}"
        );
        assert_eq!(
            lost,
            [warning(
                "formula was written as TeX code",
                "formulas were written as TeX code",
                2
            )]
        );
    }

    #[test]
    fn code_blocks_keep_their_lines_in_a_monospace_font() {
        let rtf = rtf_of("```\nfn f() {\n\tx\n}\n```\n");
        assert!(
            rtf.contains("\\pard\\plain\\sa180\\f1\\fs20 fn f() \\{\\line \\tab x\\line \\}\\par"),
            "{rtf}"
        );
    }

    #[test]
    fn quotes_and_rules_are_indents_and_borders() {
        let rtf = rtf_of("> a\n>\n> > b\n\n---\n");
        assert!(rtf.contains("\\pard\\plain\\sa180\\li720 a\\par"), "{rtf}");
        assert!(rtf.contains("\\pard\\plain\\sa180\\li1440 b\\par"), "{rtf}");
        assert!(
            rtf.contains("\\pard\\plain\\sa180\\brdrb\\brdrs\\brdrw10\\brsp20 \\par"),
            "{rtf}"
        );
    }

    #[test]
    fn raw_html_keeps_its_text_and_anchors_become_bookmarks() {
        let rtf = rtf_of(
            "<details><summary>More</summary><p>Hidden <b>text</b></p></details>\n\n\
             H<span class=\"x\">2</span>O <a id=\"here\"></a>x\n",
        );
        assert!(rtf.contains("More\\par"), "{rtf}");
        assert!(rtf.contains("Hidden {\\b text}\\par"), "{rtf}");
        assert!(
            rtf.contains("H2O {\\*\\bkmkstart _here}{\\*\\bkmkend _here}x\\par"),
            "{rtf}"
        );
    }

    #[test]
    fn clean_documents_warn_of_nothing() {
        let (_, lost) = rtf_in("# Title\n\nPlain *text*.\n", Path::new("."));
        assert!(lost.is_empty(), "{lost:?}");
    }

    /// A document with something of every kind pandoc's RTF reader reads.
    const READ_BACK: &str = "---\ntitle: Read Back\nauthor: Ann\n---\n\n\
        # Intro\n\n\
        Some *emphasis*, **strong**, ~~struck~~, H~2~O, x^2^, `code` and a \
        [link](https://example.org).[^n]\n\n\
        中文 and café.\n\n\
        ## Lists\n\n\
        - one\n- two\n  1. nested\n  2. again\n\n\
        5. five\n6. six\n\n\
        > Quoted.\n\n\
        | Name | Value |\n|------|------:|\n| a | 1 |\n| 中文 | 2 |\n\n\
        ```\nlet x = 1;\n```\n\n\
        ![red](red.png)\n\n\
        [^n]: The note[^m].\n\n\
        [^m]: Inside it.\n";

    /// [`READ_BACK`] as RTF, in a folder with its image.
    fn read_back_rtf() -> (tempfile::TempDir, PathBuf) {
        let dir = tempfile::tempdir().unwrap();
        image_file(&dir.path().join("red.png"), 20, 10);
        let (rtf, lost) = rtf_in(READ_BACK, dir.path());
        assert!(lost.is_empty(), "{lost:?}");
        let path = dir.path().join("out.rtf");
        std::fs::write(&path, rtf).unwrap();
        (dir, path)
    }

    /// The blocks of a pandoc JSON document, a line each, those nested in
    /// lists and quotes indented: `h1 text`, `p text`, `ul`, `ol 5`, `-`
    /// for each item, `quote`, `table` and `| cell | cell` for each row,
    /// `code text`. Notes' text goes to `notes`.
    fn outline(blocks: &Value, indent: &str, lines: &mut Vec<String>, notes: &mut Vec<String>) {
        for block in blocks.as_array().unwrap() {
            let c = &block["c"];
            let line = |text: String| format!("{indent}{text}");
            match block["t"].as_str().unwrap() {
                "Header" => lines.push(line(format!("h{} {}", c[0], text(&c[2], notes)))),
                "Para" | "Plain" => lines.push(line(format!("p {}", text(c, notes)))),
                "CodeBlock" => lines.push(line(format!("code {}", c[1].as_str().unwrap()))),
                "BlockQuote" => {
                    lines.push(line("quote".into()));
                    outline(c, &format!("{indent}  "), lines, notes);
                }
                kind @ ("BulletList" | "OrderedList") => {
                    let items = if kind == "BulletList" {
                        lines.push(line("ul".into()));
                        c
                    } else {
                        lines.push(line(format!("ol {}", c[0][0])));
                        &c[1]
                    };
                    for item in items.as_array().unwrap() {
                        lines.push(line("-".into()));
                        outline(item, &format!("{indent}  "), lines, notes);
                    }
                }
                "Table" => {
                    lines.push(line("table".into()));
                    let head = c[3][1].as_array().unwrap();
                    let bodies = c[4].as_array().unwrap();
                    let rows = head.iter().chain(bodies.iter().flat_map(|body| {
                        body[2]
                            .as_array()
                            .unwrap()
                            .iter()
                            .chain(body[3].as_array().unwrap())
                    }));
                    for row in rows {
                        let cells: Vec<String> = row[1]
                            .as_array()
                            .unwrap()
                            .iter()
                            .map(|cell| {
                                let mut texts = Vec::new();
                                outline(&cell[4], "", &mut texts, notes);
                                texts.join(" ")
                            })
                            .collect();
                        lines.push(line(format!("| {}", cells.join(" | "))));
                    }
                }
                other => lines.push(line(other.to_string())),
            }
        }
    }

    /// The text of pandoc JSON inlines, marked up as Markdown is, notes
    /// left out but for their text, which goes to `notes`.
    fn text(inlines: &Value, notes: &mut Vec<String>) -> String {
        let mut out = String::new();
        for inline in inlines.as_array().unwrap() {
            let c = &inline["c"];
            let mut wrap = |mark: &str, inner: &Value| {
                let inner = text(inner, notes);
                out.push_str(&format!("{mark}{inner}{mark}"));
            };
            match inline["t"].as_str().unwrap() {
                "Str" => out.push_str(c.as_str().unwrap()),
                "Space" | "SoftBreak" => out.push(' '),
                "LineBreak" => out.push_str(" / "),
                "Emph" => wrap("*", c),
                "Strong" => wrap("**", c),
                "Strikeout" => wrap("~~", c),
                "Superscript" => wrap("^", c),
                "Subscript" => wrap("~", c),
                "Underline" => wrap("", c),
                "Span" => wrap("", &c[1]),
                "Code" => out.push_str(&format!("`{}`", c[1].as_str().unwrap())),
                "Link" => {
                    let inner = text(&c[1], notes);
                    out.push_str(&format!("[{inner}]({})", c[2][0].as_str().unwrap()));
                }
                "Image" => {
                    let alt = text(&c[1], notes);
                    out.push_str(&format!("![{alt}]"));
                }
                "Note" => {
                    let mut lines = Vec::new();
                    outline(c, "", &mut lines, notes);
                    notes.push(lines.join(" / "));
                }
                other => out.push_str(&format!("<{other}>")),
            }
        }
        out
    }

    /// Our RTF, read by pandoc's RTF reader, has the source's text and
    /// structure. Skipped where pandoc isn't installed.
    #[test]
    fn pandoc_reads_the_text_and_structure_back() {
        let Some(pandoc) = installed("pandoc", find_pandoc_binary()) else {
            return;
        };
        let (_dir, path) = read_back_rtf();
        let output = Command::new(pandoc)
            .args(["-f", "rtf", "-t", "json"])
            .arg(&path)
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        let json: Value = serde_json::from_slice(&output.stdout).unwrap();
        let (mut lines, mut notes) = (Vec::new(), Vec::new());
        outline(&json["blocks"], "", &mut lines, &mut notes);
        assert_eq!(
            lines,
            [
                "p **Read Back**",
                "p Ann",
                "h1 Intro",
                "p Some *emphasis*, **strong**, ~~struck~~, H~2~O, x^2^, `code` and a \
                 [link](https://example.org).",
                "p 中文 and café.",
                "h2 Lists",
                "ul",
                "-",
                "  p one",
                "-",
                "  p two",
                "  ol 1",
                "  -",
                "    p nested",
                "  -",
                "    p again",
                "ol 5",
                "-",
                "  p five",
                "-",
                "  p six",
                // Pandoc reads no quotes: it's indented.
                "p Quoted.",
                "table",
                "| p **Name** | p **Value**",
                "| p a | p 1",
                "| p 中文 | p 2",
                "code let x = 1;",
                "p ![image]",
            ]
        );
        // The note in a note follows it, marked in it by its number.
        assert_eq!(notes, ["p The note^2^.", "p Inside it."]);
    }

    /// Our RTF, read by macOS's own reader (TextEdit's), has the source's
    /// text.
    #[cfg(target_os = "macos")]
    #[test]
    fn textedit_reads_the_text_back() {
        let (_dir, path) = read_back_rtf();
        let convert = |to: &str| {
            let output = Command::new("/usr/bin/textutil")
                .args(["-convert", to, "-stdout"])
                .arg(&path)
                .output()
                .unwrap();
            assert!(
                output.status.success(),
                "{}",
                String::from_utf8_lossy(&output.stderr)
            );
            String::from_utf8(output.stdout).unwrap()
        };
        // TextEdit reads no notes or pictures, and drops the markers of
        // lists in plain text.
        assert_eq!(
            convert("txt"),
            "Read Back\nAnn\nIntro\n\
             Some emphasis, strong, struck, H2O, x2, code and a link.\n\
             中文 and café.\nLists\none\ntwo\nnested\nagain\nfive\nsix\nQuoted.\n\
             Name\nValue\na\n1\n中文\n2\n\nlet x = 1;\n\n"
        );
        // Its HTML shows what of the structure it read.
        let html = convert("html");
        for expected in [
            "Some <i>emphasis</i>, <b>strong</b>,",
            "H<sub>2</sub>O, x<sup>2</sup>,",
            "<a href=\"https://example.org\">",
            "<p class=\"p1\"><b>Read Back</b></p>",
        ] {
            assert!(html.contains(expected), "missing {expected:?} in\n{html}");
        }
        assert_eq!(html.matches("<li ").count(), 6, "{html}");
        assert_eq!(html.matches("<ol ").count(), 2, "{html}");
        assert_eq!(html.matches("<tr>").count(), 3, "{html}");
    }
}

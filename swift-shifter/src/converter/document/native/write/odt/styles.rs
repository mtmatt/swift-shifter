//! The styles of an ODT file: the named ones in `styles.xml`, which a word
//! processor lists for the reader to restyle, and the automatic ones the
//! text needs beyond them (indents, alignment, list starts, table widths),
//! which `content.xml` declares.

use std::collections::HashMap;

use super::super::xhtml::escape_attr;

/// Named paragraph styles.
pub(super) const TEXT_BODY: &str = "Text_20_body";
/// A tight list's paragraphs: body text without the space between them.
pub(super) const LIST: &str = "List";
pub(super) const QUOTATIONS: &str = "Quotations";
pub(super) const PREFORMATTED: &str = "Preformatted_20_Text";
pub(super) const FOOTNOTE: &str = "Footnote";
pub(super) const TABLE_CONTENTS: &str = "Table_20_Contents";
pub(super) const TABLE_HEADING: &str = "Table_20_Heading";
pub(super) const HORIZONTAL_LINE: &str = "Horizontal_20_Line";
pub(super) const TITLE: &str = "Title";
pub(super) const AUTHOR: &str = "Author";
pub(super) const DATE: &str = "Date";

/// Named text styles.
pub(super) const EMPHASIS: &str = "Emphasis";
pub(super) const STRONG: &str = "Strong_20_Emphasis";
pub(super) const STRIKETHROUGH: &str = "Strikethrough";
pub(super) const SUPERSCRIPT: &str = "Superscript";
pub(super) const SUBSCRIPT: &str = "Subscript";
pub(super) const SOURCE_TEXT: &str = "Source_20_Text";
pub(super) const LINK: &str = "Internet_20_link";
pub(super) const VISITED_LINK: &str = "Visited_20_Internet_20_Link";
/// A note's number in the text.
pub(super) const NOTE_ANCHOR: &str = "Footnote_20_anchor";

/// Named list styles.
pub(super) const BULLETS: &str = "List_20_1";
pub(super) const NUMBERS: &str = "Numbering_20_123";

/// Named graphic styles, for the frames of images and formulas.
pub(super) const IMAGE_FRAME: &str = "Graphics";
pub(super) const FORMULA_FRAME: &str = "Formula";

/// How far each level of quotes indents its paragraphs, in cm.
const QUOTE_INDENT: f64 = 1.0;
/// How far each level of lists indents, in cm (half an inch).
const LIST_INDENT: f64 = 1.27;
/// List levels a list style defines; deeper lists use the last.
pub(super) const LIST_LEVELS: usize = 10;

/// The page: the paper typst uses for the computer's region, with 2 cm
/// margins. Sizes in cm.
#[derive(Debug, Clone, Copy)]
pub(super) struct Page {
    width: f64,
    height: f64,
}

const MARGIN: f64 = 2.0;

impl Page {
    pub fn for_paper(paper: &str) -> Page {
        match paper {
            "us-letter" => Page {
                width: 21.59,
                height: 27.94,
            },
            _ => Page {
                width: 21.0,
                height: 29.7,
            },
        }
    }

    pub fn text_width(&self) -> f64 {
        self.width - 2.0 * MARGIN
    }

    pub fn text_height(&self) -> f64 {
        self.height - 2.0 * MARGIN
    }
}

/// The automatic styles the text uses, each made once, in the order made.
#[derive(Default)]
pub(super) struct AutoStyles {
    xml: String,
    paragraphs: HashMap<(&'static str, u8, Option<&'static str>), String>,
    lists: HashMap<(u64, usize), String>,
    table_cells: bool,
}

impl AutoStyles {
    /// The style of a paragraph of named style `parent`, indented by
    /// `quotes` levels of quotes and aligned `align` (`start`, `center`,
    /// `end`): `parent` itself where neither applies.
    pub fn paragraph(
        &mut self,
        parent: &'static str,
        quotes: u8,
        align: Option<&'static str>,
    ) -> String {
        if quotes == 0 && align.is_none() {
            return parent.to_string();
        }
        if let Some(name) = self.paragraphs.get(&(parent, quotes, align)) {
            return name.clone();
        }
        let name = format!("P{}", self.paragraphs.len() + 1);
        let mut properties = String::new();
        if quotes > 0 {
            properties.push_str(&format!(
                " fo:margin-left=\"{}cm\"",
                cm(f64::from(quotes) * QUOTE_INDENT)
            ));
        }
        if let Some(align) = align {
            properties.push_str(&format!(" fo:text-align=\"{align}\""));
        }
        self.xml.push_str(&format!(
            "<style:style style:name=\"{name}\" style:family=\"paragraph\" style:parent-style-name=\"{parent}\">\
             <style:paragraph-properties{properties}/></style:style>\n"
        ));
        self.paragraphs
            .insert((parent, quotes, align), name.clone());
        name
    }

    /// A numbered list style whose `level` (1-based) starts at `start`:
    /// word processors take a list's first number from its style.
    pub fn numbered_list(&mut self, start: u64, level: usize) -> String {
        let level = level.min(LIST_LEVELS);
        if let Some(name) = self.lists.get(&(start, level)) {
            return name.clone();
        }
        let name = format!("L{}", self.lists.len() + 1);
        self.xml
            .push_str(&list_style(&name, None, Some((start, level))));
        self.lists.insert((start, level), name.clone());
        name
    }

    /// The styles of table `n` (1-based), `columns` wide on a text
    /// `width` cm wide, and of its cells and header cells: the table's,
    /// its columns', and the cells' and header cells' names.
    pub fn table(&mut self, n: usize, columns: usize, width: f64) -> TableStyles {
        let table = format!("Table{n}");
        let column = format!("Table{n}.A");
        self.xml.push_str(&format!(
            "<style:style style:name=\"{table}\" style:family=\"table\">\
             <style:table-properties style:width=\"{}cm\" table:align=\"margins\" fo:margin-top=\"0cm\" fo:margin-bottom=\"0.25cm\"/></style:style>\n\
             <style:style style:name=\"{column}\" style:family=\"table-column\">\
             <style:table-column-properties style:column-width=\"{}cm\" style:rel-column-width=\"1000*\"/></style:style>\n",
            cm(width),
            cm(width / columns as f64)
        ));
        if !self.table_cells {
            self.table_cells = true;
            self.xml.push_str(
                "<style:style style:name=\"TableCell\" style:family=\"table-cell\">\
                 <style:table-cell-properties fo:padding=\"0.1cm\" fo:border=\"0.5pt solid #808080\"/></style:style>\n\
                 <style:style style:name=\"TableHeaderCell\" style:family=\"table-cell\">\
                 <style:table-cell-properties fo:padding=\"0.1cm\" fo:border=\"0.5pt solid #808080\" fo:background-color=\"#eeeeee\"/></style:style>\n",
            );
        }
        TableStyles {
            table,
            column,
            cell: "TableCell",
            header_cell: "TableHeaderCell",
        }
    }

    pub fn xml(&self) -> &str {
        &self.xml
    }
}

pub(super) struct TableStyles {
    pub table: String,
    pub column: String,
    pub cell: &'static str,
    pub header_cell: &'static str,
}

/// A length in cm, to the hundredth.
pub(super) fn cm(length: f64) -> String {
    let rounded = format!("{length:.2}");
    let trimmed = rounded.trim_end_matches('0').trim_end_matches('.');
    trimmed.to_string()
}

/// A list style of `LIST_LEVELS` levels: bullets (`display` its display
/// name), or with `numbered`, numbers `1.`, the level given starting at
/// the number given and the others at 1.
fn list_style(name: &str, display: Option<&str>, numbered: Option<(u64, usize)>) -> String {
    let display = display
        .map(|d| format!(" style:display-name=\"{d}\""))
        .unwrap_or_default();
    let mut xml = format!("<text:list-style style:name=\"{name}\"{display}>\n");
    for level in 1..=LIST_LEVELS {
        let indent = cm(level as f64 * LIST_INDENT);
        let properties = format!(
            "<style:list-level-properties text:list-level-position-and-space-mode=\"label-alignment\">\
             <style:list-level-label-alignment text:label-followed-by=\"listtab\" \
             text:list-tab-stop-position=\"{indent}cm\" fo:text-indent=\"-0.635cm\" fo:margin-left=\"{indent}cm\"/>\
             </style:list-level-properties>"
        );
        match numbered {
            Some((start, at)) => {
                let start = if level == at && start != 1 {
                    format!(" text:start-value=\"{start}\"")
                } else {
                    String::new()
                };
                xml.push_str(&format!(
                    "<text:list-level-style-number text:level=\"{level}\" style:num-suffix=\".\" style:num-format=\"1\"{start}>\
                     {properties}</text:list-level-style-number>\n"
                ));
            }
            None => {
                let bullet = ["•", "◦", "▪"][(level - 1) % 3];
                xml.push_str(&format!(
                    "<text:list-level-style-bullet text:level=\"{level}\" text:bullet-char=\"{bullet}\">\
                     {properties}</text:list-level-style-bullet>\n"
                ));
            }
        }
    }
    xml.push_str("</text:list-style>\n");
    xml
}

/// The language attributes of text in `lang` (a BCP 47 tag), for spell
/// checking and hyphenation: Western languages' `fo:language` and
/// `fo:country`, or for Chinese, Japanese and Korean the Asian ones, with
/// the country their script is used in where the tag names none.
pub(super) fn language_attributes(lang: Option<&str>) -> String {
    let Some(lang) = lang else {
        return String::new();
    };
    let mut subtags = lang.split(['-', '_']);
    let language = subtags.next().unwrap_or("").to_ascii_lowercase();
    if !(2..=8).contains(&language.len()) || !language.bytes().all(|b| b.is_ascii_alphabetic()) {
        return String::new();
    }
    let mut script = None;
    let mut country = None;
    for subtag in subtags {
        match subtag.len() {
            4 if subtag.bytes().all(|b| b.is_ascii_alphabetic()) && script.is_none() => {
                script = Some(subtag.to_ascii_lowercase());
            }
            2 if subtag.bytes().all(|b| b.is_ascii_alphabetic()) => {
                country = Some(subtag.to_ascii_uppercase());
                break;
            }
            3 if subtag.bytes().all(|b| b.is_ascii_digit()) => {
                country = Some(subtag.to_string());
                break;
            }
            _ => break,
        }
    }
    let asian = matches!(language.as_str(), "zh" | "ja" | "ko");
    if asian && country.is_none() {
        country = Some(
            match (language.as_str(), script.as_deref()) {
                ("zh", Some("hant")) => "TW",
                ("zh", _) => "CN",
                ("ja", _) => "JP",
                _ => "KR",
            }
            .to_string(),
        );
    }
    let (language_attr, country_attr) = if asian {
        ("style:language-asian", "style:country-asian")
    } else {
        ("fo:language", "fo:country")
    };
    let mut attributes = format!(" {language_attr}=\"{}\"", escape_attr(&language));
    if let Some(country) = country {
        attributes.push_str(&format!(" {country_attr}=\"{}\"", escape_attr(&country)));
    }
    attributes
}

/// `styles.xml`: the named styles, for text in `lang`, on `page`.
pub(super) fn styles_xml(lang: Option<&str>, page: Page) -> String {
    let language = language_attributes(lang);
    let mut headings = String::new();
    for (level, size) in [
        (1, "130%"),
        (2, "115%"),
        (3, "101%"),
        (4, "95%"),
        (5, "85%"),
        (6, "85%"),
    ] {
        headings.push_str(&format!(
            "<style:style style:name=\"Heading_20_{level}\" style:display-name=\"Heading {level}\" style:family=\"paragraph\" \
             style:parent-style-name=\"Heading\" style:next-style-name=\"Text_20_body\" style:default-outline-level=\"{level}\" style:class=\"text\">\
             <style:text-properties fo:font-size=\"{size}\" style:font-size-asian=\"{size}\" style:font-size-complex=\"{size}\"/></style:style>\n"
        ));
    }
    let mut outline = String::new();
    for level in 1..=LIST_LEVELS {
        outline.push_str(&format!(
            "<text:outline-level-style text:level=\"{level}\" style:num-format=\"\"/>\n"
        ));
    }
    let bullets = list_style(BULLETS, Some("List 1"), None);
    let numbers = list_style(NUMBERS, Some("Numbering 123"), Some((1, 1)));
    let bold = "fo:font-weight=\"bold\" style:font-weight-asian=\"bold\" style:font-weight-complex=\"bold\"";
    let italic = "fo:font-style=\"italic\" style:font-style-asian=\"italic\" style:font-style-complex=\"italic\"";
    let mono = "style:font-name=\"Courier New\" style:font-name-complex=\"Courier New\"";
    format!(
        r##"<?xml version="1.0" encoding="UTF-8"?>
<office:document-styles {NAMESPACES} office:version="1.3">
<office:font-face-decls>
<style:font-face style:name="Courier New" svg:font-family="'Courier New'" style:font-family-generic="modern" style:font-pitch="fixed"/>
</office:font-face-decls>
<office:styles>
<style:default-style style:family="paragraph">
<style:paragraph-properties style:writing-mode="page"/>
<style:text-properties fo:font-size="12pt" style:font-size-asian="12pt" style:font-size-complex="12pt"{language}/>
</style:default-style>
<style:style style:name="Standard" style:family="paragraph" style:class="text"/>
<style:style style:name="Text_20_body" style:display-name="Text body" style:family="paragraph" style:parent-style-name="Standard" style:class="text">
<style:paragraph-properties fo:margin-top="0cm" fo:margin-bottom="0.25cm" fo:line-height="115%"/>
</style:style>
<style:style style:name="List" style:family="paragraph" style:parent-style-name="Text_20_body" style:class="list">
<style:paragraph-properties style:contextual-spacing="true"/>
</style:style>
<style:style style:name="Heading" style:family="paragraph" style:parent-style-name="Standard" style:next-style-name="Text_20_body" style:class="text">
<style:paragraph-properties fo:margin-top="0.42cm" fo:margin-bottom="0.21cm" fo:keep-with-next="always"/>
<style:text-properties fo:font-size="14pt" style:font-size-asian="14pt" style:font-size-complex="14pt" {bold}/>
</style:style>
{headings}<style:style style:name="Title" style:family="paragraph" style:parent-style-name="Heading" style:next-style-name="Author" style:class="chapter">
<style:paragraph-properties fo:text-align="center"/>
<style:text-properties fo:font-size="200%" style:font-size-asian="200%" style:font-size-complex="200%"/>
</style:style>
<style:style style:name="Author" style:family="paragraph" style:parent-style-name="Standard" style:class="chapter">
<style:paragraph-properties fo:text-align="center" fo:margin-bottom="0.1cm"/>
</style:style>
<style:style style:name="Date" style:family="paragraph" style:parent-style-name="Author" style:class="chapter">
<style:paragraph-properties fo:margin-bottom="0.42cm"/>
</style:style>
<style:style style:name="Quotations" style:family="paragraph" style:parent-style-name="Text_20_body" style:class="html">
<style:paragraph-properties fo:margin-left="1cm" fo:margin-right="1cm"/>
</style:style>
<style:style style:name="Preformatted_20_Text" style:display-name="Preformatted Text" style:family="paragraph" style:parent-style-name="Standard" style:class="html">
<style:paragraph-properties fo:margin-top="0cm" fo:margin-bottom="0.25cm" style:contextual-spacing="true" fo:background-color="#f4f4f4" fo:padding-left="0.1cm" fo:padding-right="0.1cm"/>
<style:text-properties {mono} fo:font-size="10pt" style:font-size-asian="10pt" style:font-size-complex="10pt"/>
</style:style>
<style:style style:name="Footnote" style:family="paragraph" style:parent-style-name="Standard" style:class="extra">
<style:text-properties fo:font-size="10pt" style:font-size-asian="10pt" style:font-size-complex="10pt"/>
</style:style>
<style:style style:name="Table_20_Contents" style:display-name="Table Contents" style:family="paragraph" style:parent-style-name="Standard" style:class="extra"/>
<style:style style:name="Table_20_Heading" style:display-name="Table Heading" style:family="paragraph" style:parent-style-name="Table_20_Contents" style:class="extra">
<style:paragraph-properties fo:text-align="center"/>
<style:text-properties {bold}/>
</style:style>
<style:style style:name="Horizontal_20_Line" style:display-name="Horizontal Line" style:family="paragraph" style:parent-style-name="Standard" style:next-style-name="Text_20_body" style:class="html">
<style:paragraph-properties fo:margin-top="0cm" fo:margin-bottom="0.5cm" fo:border-bottom="0.5pt solid #808080" fo:padding="0cm"/>
<style:text-properties fo:font-size="6pt" style:font-size-asian="6pt" style:font-size-complex="6pt"/>
</style:style>
<style:style style:name="Emphasis" style:family="text"><style:text-properties {italic}/></style:style>
<style:style style:name="Strong_20_Emphasis" style:display-name="Strong Emphasis" style:family="text"><style:text-properties {bold}/></style:style>
<style:style style:name="Strikethrough" style:family="text"><style:text-properties style:text-line-through-style="solid" style:text-line-through-type="single"/></style:style>
<style:style style:name="Superscript" style:family="text"><style:text-properties style:text-position="super 58%"/></style:style>
<style:style style:name="Subscript" style:family="text"><style:text-properties style:text-position="sub 58%"/></style:style>
<style:style style:name="Source_20_Text" style:display-name="Source Text" style:family="text"><style:text-properties {mono}/></style:style>
<style:style style:name="Internet_20_link" style:display-name="Internet link" style:family="text"><style:text-properties fo:color="#0563c1" style:text-underline-style="solid" style:text-underline-width="auto" style:text-underline-color="font-color"/></style:style>
<style:style style:name="Visited_20_Internet_20_Link" style:display-name="Visited Internet Link" style:family="text"><style:text-properties fo:color="#954f72" style:text-underline-style="solid" style:text-underline-width="auto" style:text-underline-color="font-color"/></style:style>
<style:style style:name="Footnote_20_Symbol" style:display-name="Footnote Symbol" style:family="text"/>
<style:style style:name="Footnote_20_anchor" style:display-name="Footnote anchor" style:family="text"><style:text-properties style:text-position="super 58%"/></style:style>
<style:style style:name="Graphics" style:family="graphic"><style:graphic-properties style:vertical-pos="top" style:vertical-rel="baseline" style:horizontal-pos="center" style:horizontal-rel="paragraph"/></style:style>
<style:style style:name="Formula" style:family="graphic"><style:graphic-properties style:vertical-pos="middle" style:vertical-rel="text"/></style:style>
{bullets}{numbers}<text:outline-style style:name="Outline">
{outline}</text:outline-style>
<text:notes-configuration text:note-class="footnote" text:citation-style-name="Footnote_20_Symbol" text:citation-body-style-name="Footnote_20_anchor" style:num-format="1" text:start-value="0" text:footnotes-position="page" text:start-numbering-at="document"/>
</office:styles>
<office:automatic-styles>
<style:page-layout style:name="Page">
<style:page-layout-properties fo:page-width="{width}cm" fo:page-height="{height}cm" style:print-orientation="portrait" fo:margin-top="{MARGIN}cm" fo:margin-bottom="{MARGIN}cm" fo:margin-left="{MARGIN}cm" fo:margin-right="{MARGIN}cm" style:writing-mode="lr-tb">
<style:footnote-sep style:width="0.02cm" style:distance-before-sep="0.1cm" style:distance-after-sep="0.1cm" style:line-style="solid" style:adjustment="left" style:rel-width="25%" style:color="#000000"/>
</style:page-layout-properties>
</style:page-layout>
</office:automatic-styles>
<office:master-styles>
<style:master-page style:name="Standard" style:page-layout-name="Page"/>
</office:master-styles>
</office:document-styles>
"##,
        width = cm(page.width),
        height = cm(page.height),
    )
}

/// The namespaces `content.xml` and `styles.xml` use.
pub(super) const NAMESPACES: &str = "xmlns:office=\"urn:oasis:names:tc:opendocument:xmlns:office:1.0\" \
xmlns:style=\"urn:oasis:names:tc:opendocument:xmlns:style:1.0\" \
xmlns:text=\"urn:oasis:names:tc:opendocument:xmlns:text:1.0\" \
xmlns:table=\"urn:oasis:names:tc:opendocument:xmlns:table:1.0\" \
xmlns:draw=\"urn:oasis:names:tc:opendocument:xmlns:drawing:1.0\" \
xmlns:fo=\"urn:oasis:names:tc:opendocument:xmlns:xsl-fo-compatible:1.0\" \
xmlns:xlink=\"http://www.w3.org/1999/xlink\" \
xmlns:svg=\"urn:oasis:names:tc:opendocument:xmlns:svg-compatible:1.0\"";

//! The parts of a DOCX package around the text: styles, list numbering,
//! settings, document properties, relationships, and the zip they go in.

use std::collections::HashMap;
use std::io::{Cursor, Write};

use zip::write::SimpleFileOptions;

use super::{escape_attr, escape_text};
use crate::converter::document::native::ast::Meta;

/// The namespaces `document.xml` and `footnotes.xml` declare: text, links,
/// math and pictures.
pub(super) const NAMESPACES: &str = "xmlns:w=\"http://schemas.openxmlformats.org/wordprocessingml/2006/main\" \
xmlns:r=\"http://schemas.openxmlformats.org/officeDocument/2006/relationships\" \
xmlns:m=\"http://schemas.openxmlformats.org/officeDocument/2006/math\" \
xmlns:wp=\"http://schemas.openxmlformats.org/drawingml/2006/wordprocessingDrawing\" \
xmlns:a=\"http://schemas.openxmlformats.org/drawingml/2006/main\" \
xmlns:pic=\"http://schemas.openxmlformats.org/drawingml/2006/picture\"";

pub(super) const XML_DECLARATION: &str =
    "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\n";

const RELATIONSHIPS_NS: &str = "http://schemas.openxmlformats.org/package/2006/relationships";
const OFFICE_RELS: &str = "http://schemas.openxmlformats.org/officeDocument/2006/relationships";

/// The page: its size, and the margins all round, in twips (1/1440 inch).
#[derive(Clone, Copy)]
pub(super) struct Paper {
    pub width: u32,
    pub height: u32,
}

/// An inch on every side, as Word's own blank document has.
pub(super) const MARGIN: u32 = 1440;

impl Paper {
    /// US Letter or A4, by the name `typst::default_paper` gives.
    pub fn named(name: &str) -> Self {
        match name {
            "us-letter" => Paper {
                width: 12240,
                height: 15840,
            },
            _ => Paper {
                width: 11906,
                height: 16838,
            },
        }
    }

    pub fn text_width(self) -> u32 {
        self.width - 2 * MARGIN
    }

    pub fn text_height(self) -> u32 {
        self.height - 2 * MARGIN
    }

    /// The section properties `document.xml`'s body ends with.
    pub fn section(self) -> String {
        format!(
            "<w:sectPr><w:pgSz w:w=\"{}\" w:h=\"{}\"/>\
             <w:pgMar w:top=\"{MARGIN}\" w:right=\"{MARGIN}\" w:bottom=\"{MARGIN}\" w:left=\"{MARGIN}\" \
             w:header=\"720\" w:footer=\"720\" w:gutter=\"0\"/></w:sectPr>",
            self.width, self.height
        )
    }
}

/// What a relationship from a part points at.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub(super) enum RelKind {
    Hyperlink,
    Image,
}

/// One part's relationships to links and images, each target once, after
/// the `reserved` ids the part's fixed relationships take.
pub(super) struct Rels {
    reserved: usize,
    list: Vec<(RelKind, String)>,
    /// Each target's index in `list`.
    index: HashMap<(RelKind, String), usize>,
}

impl Rels {
    pub fn new(reserved: usize) -> Self {
        Rels {
            reserved,
            list: Vec::new(),
            index: HashMap::new(),
        }
    }

    /// The id of the relationship to `target`, added if it's new.
    pub fn id(&mut self, kind: RelKind, target: &str) -> String {
        let next = self.list.len();
        let index = *self.index.entry((kind, target.to_string())).or_insert(next);
        if index == next {
            self.list.push((kind, target.to_string()));
        }
        format!("rId{}", self.reserved + index + 1)
    }

    /// The part's `.rels` file: the `fixed` relationships (type, target),
    /// which take the reserved ids, then the links and images.
    pub fn xml(&self, fixed: &[(&str, &str)]) -> String {
        debug_assert_eq!(fixed.len(), self.reserved);
        let mut out = format!("{XML_DECLARATION}<Relationships xmlns=\"{RELATIONSHIPS_NS}\">");
        for (i, (kind, target)) in fixed.iter().enumerate() {
            out.push_str(&format!(
                "<Relationship Id=\"rId{}\" Type=\"{OFFICE_RELS}/{kind}\" Target=\"{target}\"/>",
                i + 1
            ));
        }
        for (i, (kind, target)) in self.list.iter().enumerate() {
            let id = self.reserved + i + 1;
            let (kind, mode) = match kind {
                RelKind::Hyperlink => ("hyperlink", " TargetMode=\"External\""),
                RelKind::Image => ("image", ""),
            };
            out.push_str(&format!(
                "<Relationship Id=\"rId{id}\" Type=\"{OFFICE_RELS}/{kind}\" Target=\"{}\"{mode}/>",
                escape_attr(&uri(target))
            ));
        }
        out.push_str("</Relationships>");
        out
    }
}

/// `target` with the ASCII characters a URI can't hold percent-encoded
/// (spaces, quotes, braces, …), as Word rejects a file whose relationship
/// targets aren't URIs. A `%` already starting an escape is kept.
fn uri(target: &str) -> String {
    let bytes = target.as_bytes();
    let mut out = String::with_capacity(target.len());
    for (i, c) in target.char_indices() {
        let escaped = bytes
            .get(i + 1..i + 3)
            .is_some_and(|hex| hex.iter().all(u8::is_ascii_hexdigit));
        match c {
            '%' if escaped => out.push('%'),
            ' ' | '"' | '<' | '>' | '^' | '`' | '{' | '|' | '}' | '%' => {
                out.push_str(&format!("%{:02X}", c as u32))
            }
            c if c.is_ascii_control() => out.push_str(&format!("%{:02X}", c as u32)),
            c => out.push(c),
        }
    }
    out
}

/// The relationships `document.xml` always has, which take its first ids.
pub(super) const DOCUMENT_RELS: &[(&str, &str)] = &[
    ("styles", "styles.xml"),
    ("numbering", "numbering.xml"),
    ("footnotes", "footnotes.xml"),
    ("settings", "settings.xml"),
];

pub(super) fn package_rels() -> String {
    format!(
        "{XML_DECLARATION}<Relationships xmlns=\"{RELATIONSHIPS_NS}\">\
         <Relationship Id=\"rId1\" Type=\"{OFFICE_RELS}/officeDocument\" Target=\"word/document.xml\"/>\
         <Relationship Id=\"rId2\" Type=\"http://schemas.openxmlformats.org/package/2006/relationships/metadata/core-properties\" Target=\"docProps/core.xml\"/>\
         <Relationship Id=\"rId3\" Type=\"{OFFICE_RELS}/extended-properties\" Target=\"docProps/app.xml\"/>\
         </Relationships>"
    )
}

pub(super) fn content_types() -> String {
    let main = "application/vnd.openxmlformats-officedocument.wordprocessingml";
    format!(
        "{XML_DECLARATION}<Types xmlns=\"http://schemas.openxmlformats.org/package/2006/content-types\">\
         <Default Extension=\"rels\" ContentType=\"application/vnd.openxmlformats-package.relationships+xml\"/>\
         <Default Extension=\"xml\" ContentType=\"application/xml\"/>\
         <Default Extension=\"png\" ContentType=\"image/png\"/>\
         <Default Extension=\"jpeg\" ContentType=\"image/jpeg\"/>\
         <Override PartName=\"/word/document.xml\" ContentType=\"{main}.document.main+xml\"/>\
         <Override PartName=\"/word/styles.xml\" ContentType=\"{main}.styles+xml\"/>\
         <Override PartName=\"/word/numbering.xml\" ContentType=\"{main}.numbering+xml\"/>\
         <Override PartName=\"/word/footnotes.xml\" ContentType=\"{main}.footnotes+xml\"/>\
         <Override PartName=\"/word/settings.xml\" ContentType=\"{main}.settings+xml\"/>\
         <Override PartName=\"/docProps/core.xml\" ContentType=\"application/vnd.openxmlformats-package.core-properties+xml\"/>\
         <Override PartName=\"/docProps/app.xml\" ContentType=\"application/vnd.openxmlformats-officedocument.extended-properties+xml\"/>\
         </Types>"
    )
}

/// The title, authors, description and language, which Word shows in the
/// file's properties.
pub(super) fn core_properties(meta: &Meta, lang: Option<&str>) -> String {
    let mut fields = String::new();
    if let Some(title) = &meta.title {
        fields.push_str(&format!("<dc:title>{}</dc:title>", escape_text(title)));
    }
    if !meta.authors.is_empty() {
        fields.push_str(&format!(
            "<dc:creator>{}</dc:creator>",
            escape_text(&meta.authors.join("; "))
        ));
    }
    if let Some(description) = &meta.description {
        fields.push_str(&format!(
            "<dc:description>{}</dc:description>",
            escape_text(description)
        ));
    }
    if let Some(lang) = lang {
        fields.push_str(&format!("<dc:language>{}</dc:language>", escape_text(lang)));
    }
    let now = chrono::Utc::now().format("%Y-%m-%dT%H:%M:%SZ");
    format!(
        "{XML_DECLARATION}<cp:coreProperties \
         xmlns:cp=\"http://schemas.openxmlformats.org/package/2006/metadata/core-properties\" \
         xmlns:dc=\"http://purl.org/dc/elements/1.1/\" xmlns:dcterms=\"http://purl.org/dc/terms/\" \
         xmlns:xsi=\"http://www.w3.org/2001/XMLSchema-instance\">{fields}\
         <dcterms:created xsi:type=\"dcterms:W3CDTF\">{now}</dcterms:created>\
         <dcterms:modified xsi:type=\"dcterms:W3CDTF\">{now}</dcterms:modified>\
         </cp:coreProperties>"
    )
}

pub(super) fn app_properties() -> String {
    format!(
        "{XML_DECLARATION}<Properties xmlns=\"http://schemas.openxmlformats.org/officeDocument/2006/extended-properties\">\
         <Application>Swift Shifter</Application></Properties>"
    )
}

/// Footnotes -1 and 0 are the separator lines Word draws above the notes;
/// the math font is Word's own. Compatibility mode 15 keeps Word from
/// opening the file in compatibility mode.
pub(super) fn settings() -> String {
    format!(
        "{XML_DECLARATION}<w:settings {NAMESPACES}>\
         <w:defaultTabStop w:val=\"720\"/>\
         <w:characterSpacingControl w:val=\"doNotCompress\"/>\
         <w:footnotePr><w:footnote w:id=\"-1\"/><w:footnote w:id=\"0\"/></w:footnotePr>\
         <w:compat><w:compatSetting w:name=\"compatibilityMode\" w:uri=\"http://schemas.microsoft.com/office/word\" w:val=\"15\"/></w:compat>\
         <m:mathPr><m:mathFont m:val=\"Cambria Math\"/><m:dispDef/></m:mathPr>\
         </w:settings>"
    )
}

/// `footnotes.xml`: the separators, then the `notes` (`<w:footnote>`s).
pub(super) fn footnotes(notes: &[String]) -> String {
    let separator = |kind: &str, id: i32, mark: &str| {
        format!(
            "<w:footnote w:type=\"{kind}\" w:id=\"{id}\"><w:p><w:pPr><w:spacing w:after=\"0\" w:line=\"240\" w:lineRule=\"auto\"/></w:pPr>\
             <w:r><w:{mark}/></w:r></w:p></w:footnote>"
        )
    };
    format!(
        "{XML_DECLARATION}<w:footnotes {NAMESPACES}>{}{}{}</w:footnotes>",
        separator("separator", -1, "separator"),
        separator("continuationSeparator", 0, "continuationSeparator"),
        notes.concat()
    )
}

/// How far each level of a list is indented, and how far its marker hangs
/// to the left of its text, in twips.
pub(super) const LIST_INDENT: u32 = 720;
pub(super) const LIST_HANG: u32 = 360;

/// `numbering.xml`: a numbering of its own for each list, so each starts
/// where it says (`Some(start)` for an ordered list, `None` for bullets)
/// and none continues another's count. Every level is defined, the list's
/// own being the one its items use.
pub(super) fn numbering(lists: &[Option<u64>]) -> String {
    const BULLETS: [&str; 3] = ["•", "◦", "▪"];
    let mut abstracts = String::new();
    let mut nums = String::new();
    for (i, start) in lists.iter().enumerate() {
        abstracts.push_str(&format!(
            "<w:abstractNum w:abstractNumId=\"{i}\"><w:multiLevelType w:val=\"hybridMultilevel\"/>"
        ));
        for level in 0..9u32 {
            let (start, format, text) = match start {
                Some(start) => (*start, "decimal", format!("%{}.", level + 1)),
                None => (1, "bullet", BULLETS[level as usize % 3].to_string()),
            };
            abstracts.push_str(&format!(
                "<w:lvl w:ilvl=\"{level}\"><w:start w:val=\"{start}\"/><w:numFmt w:val=\"{format}\"/>\
                 <w:lvlText w:val=\"{text}\"/><w:lvlJc w:val=\"left\"/>\
                 <w:pPr><w:ind w:left=\"{}\" w:hanging=\"{LIST_HANG}\"/></w:pPr></w:lvl>",
                LIST_INDENT * (level + 1)
            ));
        }
        abstracts.push_str("</w:abstractNum>");
        nums.push_str(&format!(
            "<w:num w:numId=\"{}\"><w:abstractNumId w:val=\"{i}\"/></w:num>",
            i + 1
        ));
    }
    format!("{XML_DECLARATION}<w:numbering {NAMESPACES}>{abstracts}{nums}</w:numbering>")
}

/// The language Word checks spelling in: `lang` for Latin text, or, for
/// Chinese, Japanese and Korean, the East Asian language with its region,
/// as Word names them.
fn language(lang: Option<&str>) -> String {
    let Some(lang) = lang else {
        return String::new();
    };
    let primary = lang.split(['-', '_']).next().unwrap_or(lang);
    let east_asian = match lang {
        "zh-Hant" | "zh-TW" | "zh-HK" => Some("zh-TW"),
        _ if primary == "zh" => Some("zh-CN"),
        _ if primary == "ja" => Some("ja-JP"),
        _ if primary == "ko" => Some("ko-KR"),
        _ => None,
    };
    match east_asian {
        Some(region) => format!("<w:lang w:eastAsia=\"{region}\"/>"),
        None => format!("<w:lang w:val=\"{}\"/>", escape_attr(lang)),
    }
}

/// `styles.xml`. Styles take Word's built-in names (`heading 1`, `Title`,
/// `Quote`, `footnote text`, …), so Word treats them as its own; headings
/// have outline levels for its navigation pane. `Source Code`, `Verbatim
/// Char`, `Compact`, `Author` and `Date` are pandoc's names, which its
/// reader and its users know.
pub(super) fn styles(lang: Option<&str>) -> String {
    let headings: String = [(32, ""), (28, ""), (24, ""), (22, "<w:i/><w:iCs/>"), (22, ""), (22, "<w:i/><w:iCs/>")]
        .iter()
        .enumerate()
        .map(|(i, (size, extra))| {
            let level = i + 1;
            format!(
                "<w:style w:type=\"paragraph\" w:styleId=\"Heading{level}\"><w:name w:val=\"heading {level}\"/>\
                 <w:basedOn w:val=\"Normal\"/><w:next w:val=\"Normal\"/><w:uiPriority w:val=\"9\"/><w:qFormat/>\
                 <w:pPr><w:keepNext/><w:keepLines/><w:spacing w:before=\"{}\" w:after=\"120\"/><w:outlineLvl w:val=\"{i}\"/></w:pPr>\
                 <w:rPr><w:b/><w:bCs/>{extra}<w:color w:val=\"1F3864\"/><w:sz w:val=\"{size}\"/><w:szCs w:val=\"{size}\"/></w:rPr></w:style>",
                if level == 1 { 360 } else { 240 }
            )
        })
        .collect();
    let mono = "<w:rFonts w:ascii=\"Consolas\" w:hAnsi=\"Consolas\" w:cs=\"Consolas\"/>";
    let border = "w:val=\"single\" w:sz=\"4\" w:space=\"0\" w:color=\"A6A6A6\"";
    format!(
        "{XML_DECLARATION}<w:styles {NAMESPACES}>\
<w:docDefaults><w:rPrDefault><w:rPr><w:rFonts w:ascii=\"Calibri\" w:hAnsi=\"Calibri\" w:cs=\"Calibri\"/>\
<w:sz w:val=\"22\"/><w:szCs w:val=\"22\"/>{lang}</w:rPr></w:rPrDefault>\
<w:pPrDefault><w:pPr><w:spacing w:after=\"160\" w:line=\"264\" w:lineRule=\"auto\"/></w:pPr></w:pPrDefault></w:docDefaults>\
<w:style w:type=\"paragraph\" w:default=\"1\" w:styleId=\"Normal\"><w:name w:val=\"Normal\"/><w:qFormat/></w:style>\
<w:style w:type=\"character\" w:default=\"1\" w:styleId=\"DefaultParagraphFont\"><w:name w:val=\"Default Paragraph Font\"/>\
<w:uiPriority w:val=\"1\"/><w:semiHidden/><w:unhideWhenUsed/></w:style>\
<w:style w:type=\"table\" w:default=\"1\" w:styleId=\"TableNormal\"><w:name w:val=\"Normal Table\"/><w:uiPriority w:val=\"99\"/>\
<w:semiHidden/><w:unhideWhenUsed/><w:tblPr><w:tblInd w:w=\"0\" w:type=\"dxa\"/><w:tblCellMar><w:top w:w=\"0\" w:type=\"dxa\"/>\
<w:left w:w=\"108\" w:type=\"dxa\"/><w:bottom w:w=\"0\" w:type=\"dxa\"/><w:right w:w=\"108\" w:type=\"dxa\"/></w:tblCellMar></w:tblPr></w:style>\
<w:style w:type=\"numbering\" w:default=\"1\" w:styleId=\"NoList\"><w:name w:val=\"No List\"/><w:uiPriority w:val=\"99\"/>\
<w:semiHidden/><w:unhideWhenUsed/></w:style>\
<w:style w:type=\"paragraph\" w:styleId=\"Title\"><w:name w:val=\"Title\"/><w:basedOn w:val=\"Normal\"/><w:next w:val=\"Normal\"/>\
<w:uiPriority w:val=\"10\"/><w:qFormat/><w:pPr><w:keepNext/><w:keepLines/><w:spacing w:before=\"240\" w:after=\"240\"/><w:jc w:val=\"center\"/></w:pPr>\
<w:rPr><w:b/><w:bCs/><w:color w:val=\"1F3864\"/><w:sz w:val=\"40\"/><w:szCs w:val=\"40\"/></w:rPr></w:style>\
<w:style w:type=\"paragraph\" w:customStyle=\"1\" w:styleId=\"Author\"><w:name w:val=\"Author\"/><w:basedOn w:val=\"Normal\"/>\
<w:next w:val=\"Normal\"/><w:qFormat/><w:pPr><w:keepNext/><w:keepLines/><w:spacing w:after=\"60\"/><w:jc w:val=\"center\"/></w:pPr></w:style>\
<w:style w:type=\"paragraph\" w:customStyle=\"1\" w:styleId=\"Date\"><w:name w:val=\"Date\"/><w:basedOn w:val=\"Normal\"/>\
<w:next w:val=\"Normal\"/><w:qFormat/><w:pPr><w:keepNext/><w:keepLines/><w:spacing w:after=\"240\"/><w:jc w:val=\"center\"/></w:pPr></w:style>\
{headings}\
<w:style w:type=\"paragraph\" w:styleId=\"Quote\"><w:name w:val=\"Quote\"/><w:basedOn w:val=\"Normal\"/><w:next w:val=\"Normal\"/>\
<w:uiPriority w:val=\"29\"/><w:qFormat/><w:pPr><w:pBdr><w:left w:val=\"single\" w:sz=\"18\" w:space=\"8\" w:color=\"D0D0D0\"/></w:pBdr>\
<w:ind w:left=\"720\"/></w:pPr><w:rPr><w:color w:val=\"595959\"/></w:rPr></w:style>\
<w:style w:type=\"paragraph\" w:customStyle=\"1\" w:styleId=\"SourceCode\"><w:name w:val=\"Source Code\"/><w:basedOn w:val=\"Normal\"/>\
<w:qFormat/><w:pPr><w:shd w:val=\"clear\" w:color=\"auto\" w:fill=\"F5F5F5\"/><w:spacing w:after=\"160\" w:line=\"240\" w:lineRule=\"auto\"/></w:pPr>\
<w:rPr>{mono}<w:sz w:val=\"20\"/><w:szCs w:val=\"20\"/></w:rPr></w:style>\
<w:style w:type=\"paragraph\" w:customStyle=\"1\" w:styleId=\"Compact\"><w:name w:val=\"Compact\"/><w:basedOn w:val=\"Normal\"/>\
<w:qFormat/><w:pPr><w:spacing w:before=\"36\" w:after=\"36\"/></w:pPr></w:style>\
<w:style w:type=\"paragraph\" w:styleId=\"FootnoteText\"><w:name w:val=\"footnote text\"/><w:basedOn w:val=\"Normal\"/>\
<w:uiPriority w:val=\"99\"/><w:unhideWhenUsed/><w:pPr><w:spacing w:after=\"0\" w:line=\"240\" w:lineRule=\"auto\"/></w:pPr>\
<w:rPr><w:sz w:val=\"20\"/><w:szCs w:val=\"20\"/></w:rPr></w:style>\
<w:style w:type=\"character\" w:styleId=\"FootnoteReference\"><w:name w:val=\"footnote reference\"/><w:uiPriority w:val=\"99\"/>\
<w:unhideWhenUsed/><w:rPr><w:vertAlign w:val=\"superscript\"/></w:rPr></w:style>\
<w:style w:type=\"character\" w:styleId=\"Hyperlink\"><w:name w:val=\"Hyperlink\"/><w:uiPriority w:val=\"99\"/><w:unhideWhenUsed/>\
<w:rPr><w:color w:val=\"0563C1\"/><w:u w:val=\"single\"/></w:rPr></w:style>\
<w:style w:type=\"character\" w:customStyle=\"1\" w:styleId=\"VerbatimChar\"><w:name w:val=\"Verbatim Char\"/>\
<w:rPr>{mono}<w:sz w:val=\"20\"/><w:szCs w:val=\"20\"/><w:shd w:val=\"clear\" w:color=\"auto\" w:fill=\"F2F2F2\"/></w:rPr></w:style>\
<w:style w:type=\"table\" w:customStyle=\"1\" w:styleId=\"Table\"><w:name w:val=\"Table\"/><w:basedOn w:val=\"TableNormal\"/>\
<w:uiPriority w:val=\"59\"/><w:pPr><w:spacing w:after=\"0\"/></w:pPr>\
<w:tblPr><w:tblBorders><w:top {border}/><w:left {border}/><w:bottom {border}/><w:right {border}/>\
<w:insideH {border}/><w:insideV {border}/></w:tblBorders>\
<w:tblCellMar><w:top w:w=\"40\" w:type=\"dxa\"/><w:left w:w=\"108\" w:type=\"dxa\"/><w:bottom w:w=\"40\" w:type=\"dxa\"/>\
<w:right w:w=\"108\" w:type=\"dxa\"/></w:tblCellMar></w:tblPr>\
<w:tblStylePr w:type=\"firstRow\"><w:rPr><w:b/><w:bCs/></w:rPr><w:tcPr><w:shd w:val=\"clear\" w:color=\"auto\" w:fill=\"F2F2F2\"/></w:tcPr></w:tblStylePr>\
</w:style></w:styles>",
        lang = language(lang),
    )
}

/// The zip: `[Content_Types].xml` first, as Office writes it.
pub(super) fn zip(files: &[(String, Vec<u8>)]) -> Result<Vec<u8>, String> {
    let error = |e: &dyn std::fmt::Display| format!("Failed to write the DOCX: {e}");
    let mut zip = zip::ZipWriter::new(Cursor::new(Vec::new()));
    let deflated =
        SimpleFileOptions::default().compression_method(zip::CompressionMethod::Deflated);
    for (name, data) in files {
        zip.start_file(name.as_str(), deflated)
            .map_err(|e| error(&e))?;
        zip.write_all(data).map_err(|e| error(&e))?;
    }
    Ok(zip.finish().map_err(|e| error(&e))?.into_inner())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn relationship_targets_are_uris() {
        assert_eq!(
            uri("https://e.org/a b?q={x}"),
            "https://e.org/a%20b?q=%7Bx%7D"
        );
        assert_eq!(uri("my%20file 100%.md"), "my%20file%20100%25.md");
        assert_eq!(uri("https://例え.jp/パス"), "https://例え.jp/パス");
        let mut rels = Rels::new(4);
        assert_eq!(rels.id(RelKind::Hyperlink, "a"), "rId5");
        assert_eq!(rels.id(RelKind::Image, "a"), "rId6");
        assert_eq!(rels.id(RelKind::Hyperlink, "a"), "rId5");
    }
}

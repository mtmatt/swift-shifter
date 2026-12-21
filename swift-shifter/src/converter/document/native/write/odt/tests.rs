use std::collections::HashMap;
use std::io::{Cursor, Read};
use std::path::PathBuf;

use base64::Engine;

use super::*;
use crate::converter::document::binaries::find_pandoc_binary;
use crate::converter::document::native::read::markdown;
use crate::test_tools::installed;

/// An ODT file opened up.
struct Odt {
    names: Vec<String>,
    files: HashMap<String, Vec<u8>>,
    first_stored: bool,
    warnings: Vec<Warning>,
}

impl Odt {
    fn text(&self, name: &str) -> String {
        String::from_utf8(self.files[name].clone()).unwrap()
    }

    /// `office:text`'s content.
    fn body(&self) -> String {
        let content = self.text("content.xml");
        let start = content.find("<office:text>\n").unwrap() + "<office:text>\n".len();
        let end = content.find("</office:text>").unwrap();
        content[start..end].to_string()
    }

    /// The warnings' messages.
    fn messages(&self) -> Vec<String> {
        self.warnings.iter().map(Warning::message).collect()
    }
}

fn open(odt: &[u8], warnings: Vec<Warning>) -> Odt {
    let mut archive = zip::ZipArchive::new(Cursor::new(odt)).unwrap();
    let first_stored = archive.by_index(0).unwrap().compression() == zip::CompressionMethod::Stored;
    let mut names = Vec::new();
    let mut files = HashMap::new();
    for i in 0..archive.len() {
        let mut file = archive.by_index(i).unwrap();
        let mut data = Vec::new();
        file.read_to_end(&mut data).unwrap();
        names.push(file.name().to_string());
        files.insert(file.name().to_string(), data);
    }
    Odt {
        names,
        files,
        first_stored,
        warnings,
    }
}

/// `doc` written on A4, its images read from `base`, and checked to be a
/// well-formed package.
fn write_doc(doc: &Document, base: &Path) -> Odt {
    let (bytes, warnings) = write_on(doc, base, Page::for_paper("a4")).unwrap();
    let odt = open(&bytes, warnings);
    assert_well_formed(&odt);
    odt
}

fn odt_in(md: &str, base: &Path) -> Odt {
    write_doc(&markdown::read(md), base)
}

/// `md` written with no images to find.
fn write_md(md: &str) -> Odt {
    odt_in(md, tempfile::tempdir().unwrap().path())
}

/// `mimetype` comes first, uncompressed; every XML part parses; and the
/// manifest lists exactly the files, and the formula objects' folders.
fn assert_well_formed(odt: &Odt) {
    assert_eq!(odt.names[0], "mimetype");
    assert!(odt.first_stored, "mimetype must be stored");
    assert_eq!(odt.files["mimetype"], package::MIMETYPE.as_bytes());
    for (name, data) in &odt.files {
        if name.ends_with(".xml") {
            let text = std::str::from_utf8(data).unwrap();
            roxmltree::Document::parse(text).unwrap_or_else(|e| panic!("{name}: {e}\n{text}"));
        }
    }
    let manifest = odt.text("META-INF/manifest.xml");
    let manifest = roxmltree::Document::parse(&manifest).unwrap();
    let mut listed: Vec<String> = manifest
        .descendants()
        .filter(|n| n.has_tag_name("file-entry"))
        .map(|n| {
            n.attribute((
                "urn:oasis:names:tc:opendocument:xmlns:manifest:1.0",
                "full-path",
            ))
            .unwrap()
            .to_string()
        })
        .collect();
    listed.sort();
    let mut packaged: Vec<String> = odt
        .names
        .iter()
        .filter(|n| *n != "mimetype" && *n != "META-INF/manifest.xml")
        .cloned()
        .collect();
    packaged.push("/".into());
    for name in &odt.names {
        if let Some(dir) = name.strip_suffix("/content.xml") {
            packaged.push(format!("{dir}/"));
        }
    }
    packaged.sort();
    assert_eq!(listed, packaged);
}

#[test]
fn every_fixture_writes_a_well_formed_file() {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/docs");
    for entry in std::fs::read_dir(&dir).unwrap() {
        let path = entry.unwrap().path();
        let source = || std::fs::read_to_string(&path).unwrap();
        let doc = match path.extension().and_then(|e| e.to_str()) {
            Some("md") => markdown::read(&source()),
            Some("html") => read::html::read(&source()),
            Some("txt") => read::plain::read(&source()),
            Some("typ") => read::typst::read_in_reporting(&source(), &dir).0,
            _ => continue,
        };
        write_doc(&doc, &dir);
    }
}

#[test]
fn headings_and_inline_styles_use_named_styles() {
    let body = write_md("# Intro\n\nA *b* **c** ~~d~~ x^2^ H~2~O `g  h`\\\nnext\n").body();
    assert!(
        body.starts_with(
            "<text:h text:style-name=\"Heading_20_1\" text:outline-level=\"1\">\
             <text:bookmark text:name=\"intro\"/>Intro</text:h>\n"
        ),
        "{body}"
    );
    for expected in [
        "<text:p text:style-name=\"Text_20_body\">A ",
        "<text:span text:style-name=\"Emphasis\">b</text:span>",
        "<text:span text:style-name=\"Strong_20_Emphasis\">c</text:span>",
        "<text:span text:style-name=\"Strikethrough\">d</text:span>",
        "x<text:span text:style-name=\"Superscript\">2</text:span>",
        "H<text:span text:style-name=\"Subscript\">2</text:span>O",
        "<text:span text:style-name=\"Source_20_Text\">g <text:s/>h</text:span>\
         <text:line-break/>next</text:p>",
    ] {
        assert!(body.contains(expected), "{expected} in {body}");
    }
    let styles = write_md("x").text("styles.xml");
    for style in [
        "Heading_20_6",
        "Title",
        "Quotations",
        "Preformatted_20_Text",
        "List_20_1",
        "Numbering_20_123",
        "Table_20_Heading",
        "Emphasis",
        "Source_20_Text",
    ] {
        assert!(
            styles.contains(&format!("style:name=\"{style}\"")),
            "{style} in {styles}"
        );
    }
}

#[test]
fn white_space_that_odf_collapses_is_kept_in_code() {
    let mut out = String::new();
    push_preserved(&mut out, "  a  b\tc\n d ");
    assert_eq!(
        out,
        "<text:s text:c=\"2\"/>a <text:s/>b<text:tab/>c<text:line-break/><text:s/>d "
    );
    // A paragraph a line, which the style spaces as one block.
    let body = write_md("```rust\nfn  main() {\n\tx < 1;\n\n}\n```\n").body();
    assert_eq!(
        body,
        "<text:p text:style-name=\"Preformatted_20_Text\">fn <text:s/>main() {</text:p>\n\
         <text:p text:style-name=\"Preformatted_20_Text\"><text:tab/>x &lt; 1;</text:p>\n\
         <text:p text:style-name=\"Preformatted_20_Text\"></text:p>\n\
         <text:p text:style-name=\"Preformatted_20_Text\">}</text:p>\n"
    );
}

#[test]
fn text_is_escaped_and_characters_xml_lacks_dropped() {
    let body = write_md("a < b & c \u{1}d \"e\"\n").body();
    assert!(
        body.contains(">a &lt; b &amp; c d \"e\"</text:p>"),
        "{body}"
    );
}

#[test]
fn quotes_indent_their_paragraphs() {
    let odt = write_md("> a\n>\n> > b\n>\n> > ```\n> > c\n> > ```\n");
    let body = odt.body();
    assert!(
        body.contains("<text:p text:style-name=\"Quotations\">a</text:p>"),
        "{body}"
    );
    assert!(
        body.contains("<text:p text:style-name=\"P1\">b</text:p>"),
        "{body}"
    );
    assert!(
        body.contains("<text:p text:style-name=\"P2\">c</text:p>"),
        "{body}"
    );
    let content = odt.text("content.xml");
    for expected in [
        "style:name=\"P1\" style:family=\"paragraph\" style:parent-style-name=\"Quotations\">\
         <style:paragraph-properties fo:margin-left=\"2cm\"/>",
        "style:name=\"P2\" style:family=\"paragraph\" style:parent-style-name=\"Preformatted_20_Text\">\
         <style:paragraph-properties fo:margin-left=\"2cm\"/>",
    ] {
        assert!(content.contains(expected), "{expected} in {content}");
    }
}

#[test]
fn lists_nest_and_number_from_their_start() {
    let odt = write_md("3. a\n4. b\n   - c\n\n<!-- -->\n\n- [x] d\n- [ ] e\n\n1. f\n");
    let body = odt.body();
    assert_eq!(
        body,
        "<text:list text:style-name=\"L1\">\n\
         <text:list-item><text:p text:style-name=\"List\">a</text:p>\n</text:list-item>\n\
         <text:list-item><text:p text:style-name=\"List\">b</text:p>\n\
         <text:list text:style-name=\"List_20_1\">\n\
         <text:list-item><text:p text:style-name=\"List\">c</text:p>\n</text:list-item>\n\
         </text:list>\n</text:list-item>\n</text:list>\n\
         <text:list text:style-name=\"List_20_1\">\n\
         <text:list-item><text:p text:style-name=\"List\">☒ d</text:p>\n</text:list-item>\n\
         <text:list-item><text:p text:style-name=\"List\">☐ e</text:p>\n</text:list-item>\n\
         </text:list>\n\
         <text:list text:style-name=\"Numbering_20_123\">\n\
         <text:list-item><text:p text:style-name=\"List\">f</text:p>\n</text:list-item>\n\
         </text:list>\n"
    );
    let content = odt.text("content.xml");
    assert!(
        content.contains(
            "<text:list-level-style-number text:level=\"1\" style:num-suffix=\".\" \
             style:num-format=\"1\" text:start-value=\"3\">"
        ),
        "{content}"
    );
    // Loose items keep body text's spacing.
    let body = write_md("- a\n\n- b\n").body();
    assert!(
        body.contains("<text:p text:style-name=\"Text_20_body\">a</text:p>"),
        "{body}"
    );
}

/// A list item can't hold a table: the lists around it close before it,
/// and open again where there's more of them, numbered on.
#[test]
fn a_table_in_a_list_closes_it_and_opens_it_again() {
    let table = |indent: &str| format!("{indent}| x |\n{indent}|---|\n{indent}| 1 |");
    // The next item opens the list again.
    let odt = write_md(&format!("1. a\n\n{}\n\n2. b\n", table("   ")));
    let body = odt.body();
    assert!(
        body.starts_with(
            "<text:list text:style-name=\"Numbering_20_123\">\n\
             <text:list-item><text:p text:style-name=\"Text_20_body\">a</text:p>\n\
             </text:list-item></text:list>\n<table:table "
        ),
        "{body}"
    );
    assert!(
        body.ends_with(
            "</table:table>\n<text:list text:style-name=\"L1\"><text:list-item>\
             <text:p text:style-name=\"Text_20_body\">b</text:p>\n</text:list-item>\n</text:list>\n"
        ),
        "{body}"
    );
    let content = odt.text("content.xml");
    assert!(
        content.contains(
            "text:level=\"1\" style:num-suffix=\".\" style:num-format=\"1\" text:start-value=\"2\">"
        ),
        "{content}"
    );
    // The rest of an item, in a list in a list, is in headers, which have
    // no number; a list a table ends isn't opened again.
    let body = write_md(&format!(
        "1. a\n\n   - b\n\n{}\n\n     after\n\n2. c\n\n   - d\n\n{}\n",
        table("     "),
        table("     ")
    ))
    .body();
    let first = body.find("<table:table ").unwrap();
    assert!(
        body[..first].ends_with("</text:list-item></text:list>\n</text:list-item></text:list>\n"),
        "{body}"
    );
    assert!(
        body[first..].contains(
            "</table:table>\n<text:list text:style-name=\"L1\"><text:list-header>\
             <text:list text:style-name=\"List_20_1\"><text:list-header>\
             <text:p text:style-name=\"Text_20_body\">after</text:p>\n\
             </text:list-header>\n</text:list>\n</text:list-header>\n\
             <text:list-item><text:p text:style-name=\"Text_20_body\">c</text:p>\n"
        ),
        "{body}"
    );
    assert!(body.ends_with("</table:table>\n"), "{body}");
}

#[test]
fn tables_have_a_header_row_aligned_cells_and_full_rows() {
    let odt = write_md("| a | b | c |\n|:-:|--:|---|\n| 1 | 2 |\n");
    let body = odt.body();
    assert!(
        body.starts_with(
            "<table:table table:name=\"Table1\" table:style-name=\"Table1\">\n\
             <table:table-column table:style-name=\"Table1.A\" table:number-columns-repeated=\"3\"/>\n\
             <table:table-header-rows>\n<table:table-row>"
        ),
        "{body}"
    );
    for expected in [
        "<table:table-cell table:style-name=\"TableHeaderCell\" office:value-type=\"string\">\
         <text:p text:style-name=\"P1\">a</text:p>",
        "<text:p text:style-name=\"P2\">b</text:p>",
        "<text:p text:style-name=\"Table_20_Heading\">c</text:p>",
        "<table:table-cell table:style-name=\"TableCell\" office:value-type=\"string\">\
         <text:p text:style-name=\"P3\">1</text:p>",
        "<text:p text:style-name=\"P4\">2</text:p>",
        // The short row is filled out.
        "<text:p text:style-name=\"Table_20_Contents\"></text:p>",
    ] {
        assert!(body.contains(expected), "{expected} in {body}");
    }
    let content = odt.text("content.xml");
    assert!(content.contains("style:parent-style-name=\"Table_20_Heading\"><style:paragraph-properties fo:text-align=\"center\"/>"));
    assert!(content.contains("style:parent-style-name=\"Table_20_Contents\"><style:paragraph-properties fo:text-align=\"end\"/>"));
    assert!(content.contains("<style:table-column-properties style:column-width=\"5.67cm\""));
}

#[test]
fn notes_are_written_where_first_referred_to() {
    let body = write_md("A[^n] B[^n] C[^x].\n\n[^n]: The *note*.\n").body();
    assert_eq!(
        body,
        "<text:p text:style-name=\"Text_20_body\">A<text:note text:id=\"ftn1\" text:note-class=\"footnote\">\
         <text:note-citation>1</text:note-citation><text:note-body>\
         <text:p text:style-name=\"Footnote\">The <text:span text:style-name=\"Emphasis\">note</text:span>.</text:p>\n\
         </text:note-body></text:note> B<text:span text:style-name=\"Footnote_20_anchor\">\
         <text:note-ref text:note-class=\"footnote\" text:reference-format=\"text\" text:ref-name=\"ftn1\">1</text:note-ref>\
         </text:span> C[^x].</text:p>\n"
    );
}

/// ODF has no notes in notes: one follows the note it's in, which refers
/// to it, numbered as typst numbers them.
#[test]
fn a_note_in_a_note_follows_it() {
    let odt = write_md("A[^a] B[^b]\n\n[^a]: In a[^c].\n\n[^b]: B.\n\n[^c]: C[^d].\n\n[^d]: D.\n");
    let body = odt.body();
    let citations: Vec<&str> = body
        .match_indices("<text:note-citation>")
        .map(|(i, _)| &body[i + 20..i + 21])
        .collect();
    assert_eq!(citations, ["1", "2", "3", "4"], "{body}");
    let notes: Vec<&str> = body
        .match_indices("<text:note text:id=\"")
        .map(|(i, _)| &body[i + 20..i + 24])
        .collect();
    assert_eq!(notes, ["ftn1", "ftn2", "ftn3", "ftn4"], "{body}");
    assert!(
        body.contains("In a<text:span text:style-name=\"Footnote_20_anchor\"><text:note-ref text:note-class=\"footnote\" text:reference-format=\"text\" text:ref-name=\"ftn2\">2</text:note-ref></text:span>.</text:p>"),
        "{body}"
    );
    // Note a's ends before c's starts, and c's before d's, in the text.
    let a = body.find("ftn1").unwrap();
    let c = body.find("text:id=\"ftn2\"").unwrap();
    let d = body.find("text:id=\"ftn3\"").unwrap();
    assert!(body[a..c].contains("</text:note>") && body[c..d].contains("</text:note>"));
    assert_eq!(
        odt.messages(),
        ["2 notes inside notes were placed after the notes they're in"]
    );
}

/// A long chain of notes, each in the one before, is written in turn,
/// not by recursion.
#[test]
fn a_long_chain_of_notes_in_notes_stays_within_the_stack() {
    let n = 3000;
    let mut md = String::from("Text[^1]\n\n");
    for i in 1..n {
        md.push_str(&format!("[^{i}]: Note {i}[^{}]\n\n", i + 1));
    }
    md.push_str(&format!("[^{n}]: Last.\n"));
    let odt = write_md(&md);
    let body = odt.body();
    assert_eq!(body.matches("<text:note ").count(), n);
    assert!(body.contains(&format!("<text:note-citation>{n}</text:note-citation>")));
    assert_eq!(
        odt.messages(),
        [format!(
            "{} notes inside notes were placed after the notes they're in",
            n - 1
        )]
    );
}

/// The title block marks the notes on the title and authors, which come
/// first in number.
#[test]
fn the_title_block_marks_its_notes() {
    let doc = super::super::tests::noted();
    let body = write_doc(&doc, Path::new(".")).body();
    assert!(
        body.starts_with(
            "<text:p text:style-name=\"Title\">T<text:note text:id=\"ftn-meta-1\" text:note-class=\"footnote\">\
             <text:note-citation>1</text:note-citation><text:note-body><text:p text:style-name=\"Footnote\">On T</text:p>\n\
             </text:note-body></text:note></text:p>\n\
             <text:p text:style-name=\"Author\">A<text:note text:id=\"ftn-meta-2\""
        ),
        "{body}"
    );
    assert!(
        body.contains("<text:p text:style-name=\"Author\">B</text:p>\n<text:p text:style-name=\"Text_20_body\">Body</text:p>"),
        "{body}"
    );
    // A note in the body comes after them in number.
    let mut doc = doc;
    doc.blocks
        .push(Block::Paragraph(vec![Inline::FootnoteRef("b".into())]));
    doc.blocks.push(Block::FootnoteDefinition {
        label: "b".into(),
        content: vec![Block::Paragraph(vec![Inline::Text("On body".into())])],
    });
    let body = write_doc(&doc, Path::new(".")).body();
    assert!(
        body.contains("<text:note text:id=\"ftn1\" text:note-class=\"footnote\"><text:note-citation>3</text:note-citation>"),
        "{body}"
    );
    // A document opening with its title shows that heading, and refers
    // to the notes from a paragraph naming what they're on.
    let mut doc = super::super::tests::noted();
    doc.blocks.insert(
        0,
        Block::Heading {
            level: 1,
            content: vec![Inline::Text("T".into())],
        },
    );
    let body = write_doc(&doc, Path::new(".")).body();
    assert!(!body.contains("style-name=\"Title\""), "{body}");
    let heading = body.find("<text:h").unwrap();
    let authors = body.find("style-name=\"Author\">A</text:p>").unwrap();
    let named = body.find(">T<text:note").unwrap();
    assert!(heading < authors && authors < named, "{body}");
}

#[test]
fn metadata_goes_into_meta_xml() {
    let odt = write_md(
        "---\ntitle: T & U\nauthor: [Ann, Bo]\ndate: 2024-05-01\nlang: en-GB\n\
         description: About <it>\n---\n\nText\n",
    );
    let meta = odt.text("meta.xml");
    for expected in [
        "<dc:title>T &amp; U</dc:title>",
        "<dc:description>About &lt;it&gt;</dc:description>",
        "<meta:initial-creator>Ann; Bo</meta:initial-creator>",
        "<dc:creator>Ann; Bo</dc:creator>",
        "<dc:language>en-GB</dc:language>",
    ] {
        assert!(meta.contains(expected), "{expected} in {meta}");
    }
    let body = odt.body();
    assert!(
        body.starts_with(
            "<text:p text:style-name=\"Title\">T &amp; U</text:p>\n\
             <text:p text:style-name=\"Author\">Ann</text:p>\n\
             <text:p text:style-name=\"Author\">Bo</text:p>\n\
             <text:p text:style-name=\"Date\">2024-05-01</text:p>\n"
        ),
        "{body}"
    );
    let styles = odt.text("styles.xml");
    assert!(
        styles.contains("fo:language=\"en\" fo:country=\"GB\"/>"),
        "{styles}"
    );
    // The language of CJK text, found when not declared.
    let odt = write_md("這是繁體中文的段落，說明文件。\n");
    assert!(
        odt.text("meta.xml")
            .contains("<dc:language>zh-Hant</dc:language>")
    );
    assert!(
        odt.text("styles.xml")
            .contains("style:language-asian=\"zh\" style:country-asian=\"TW\"")
    );
}

#[test]
fn language_tags_become_odf_attributes() {
    assert_eq!(
        styles::language_attributes(Some("en-GB")),
        " fo:language=\"en\" fo:country=\"GB\""
    );
    assert_eq!(
        styles::language_attributes(Some("fr")),
        " fo:language=\"fr\""
    );
    assert_eq!(
        styles::language_attributes(Some("es-419")),
        " fo:language=\"es\" fo:country=\"419\""
    );
    assert_eq!(
        styles::language_attributes(Some("zh-Hans")),
        " style:language-asian=\"zh\" style:country-asian=\"CN\""
    );
    assert_eq!(
        styles::language_attributes(Some("zh-Hant-HK")),
        " style:language-asian=\"zh\" style:country-asian=\"HK\""
    );
    assert_eq!(
        styles::language_attributes(Some("ja")),
        " style:language-asian=\"ja\" style:country-asian=\"JP\""
    );
    assert_eq!(styles::language_attributes(Some("x")), "");
    assert_eq!(styles::language_attributes(Some("\"><")), "");
    assert_eq!(styles::language_attributes(None), "");
}

/// A PNG `width` by `height` pixels.
fn png(width: u32, height: u32) -> Vec<u8> {
    let mut png = Vec::new();
    ::image::RgbImage::new(width, height)
        .write_to(&mut Cursor::new(&mut png), ::image::ImageFormat::Png)
        .unwrap();
    png
}

#[test]
fn images_are_packaged_once_sized_and_converted() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("a.png"), png(192, 96)).unwrap();
    std::fs::write(dir.path().join("wide.png"), png(1920, 96)).unwrap();
    ::image::RgbImage::new(4, 2)
        .save(dir.path().join("b.bmp"))
        .unwrap();
    std::fs::write(
        dir.path().join("pic.svg"),
        "<svg xmlns=\"http://www.w3.org/2000/svg\"/>",
    )
    .unwrap();
    let b64 = base64::engine::general_purpose::STANDARD.encode(png(2, 2));
    let odt = odt_in(
        &format!(
            "![A & B](a.png \"Ti\") ![again](a.png) ![](b.bmp) ![wide](wide.png)\n\n\
             ![remote](https://e.org/c.png) ![vector](pic.svg) ![gone](missing.png) ![](missing.jpg)\n\n\
             ![data](data:image/png;base64,{b64}) ![data svg](data:image/svg+xml;utf8,<svg/>)\n"
        ),
        dir.path(),
    );
    let pictures: Vec<&String> = odt
        .names
        .iter()
        .filter(|n| n.starts_with("Pictures/"))
        .collect();
    assert_eq!(
        pictures,
        [
            "Pictures/1.png",
            "Pictures/2.png",
            "Pictures/3.png",
            "Pictures/4.png"
        ]
    );
    assert_eq!(odt.files["Pictures/1.png"], png(192, 96));
    assert!(odt.files["Pictures/2.png"].starts_with(b"\x89PNG"));
    let body = odt.body();
    for expected in [
        "<draw:frame draw:style-name=\"Graphics\" draw:name=\"Image1\" text:anchor-type=\"as-char\" \
         svg:width=\"5.08cm\" svg:height=\"2.54cm\" draw:z-index=\"0\">\
         <draw:image xlink:href=\"Pictures/1.png\" xlink:type=\"simple\" xlink:show=\"embed\" \
         xlink:actuate=\"onLoad\" draw:mime-type=\"image/png\"/>\
         <svg:title>Ti</svg:title><svg:desc>A &amp; B</svg:desc></draw:frame>",
        "draw:name=\"Image2\" text:anchor-type=\"as-char\" svg:width=\"5.08cm\"",
        "<draw:image xlink:href=\"Pictures/2.png\"",
        // Scaled down to the text's width.
        "svg:width=\"17cm\" svg:height=\"0.85cm\"",
        "[remote] [vector] [gone] [image]",
        "<draw:image xlink:href=\"Pictures/4.png\"",
        "[data svg]",
    ] {
        assert!(body.contains(expected), "{expected} in {body}");
    }
    assert_eq!(
        odt.messages(),
        [
            "1 remote image became its alt text",
            "2 SVG images became their alt text",
            "2 missing or unreadable images became their alt text",
        ]
    );
    let manifest = odt.text("META-INF/manifest.xml");
    assert!(
        manifest.contains(
            "<manifest:file-entry manifest:full-path=\"Pictures/1.png\" manifest:media-type=\"image/png\"/>"
        ),
        "{manifest}"
    );
}

#[test]
fn a_picture_alone_is_centred_and_fits_a_table_cell() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("a.png"), png(960, 96)).unwrap();
    let odt = odt_in(
        "![a](a.png)\n\n| x | y |\n|---|---|\n| ![a](a.png) | |\n",
        dir.path(),
    );
    let body = odt.body();
    assert!(
        body.starts_with("<text:p text:style-name=\"P1\"><draw:frame"),
        "{body}"
    );
    assert!(
        odt.text("content.xml")
            .contains("style:parent-style-name=\"Text_20_body\"><style:paragraph-properties fo:text-align=\"center\"/>")
    );
    // Half the text's width, less the cell's padding.
    assert!(body.contains("svg:width=\"8.3cm\""), "{body}");
}

#[test]
fn math_is_a_mathml_object_or_tex() {
    let odt = write_md("$x^2 < y$ and $a~b$\n\n$$\\frac{1}{2}$$\n\nBad $\\frac{1}$.\n");
    let first = odt.text("Object 1/content.xml");
    assert!(
        first.starts_with(
            "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n\
             <math xmlns=\"http://www.w3.org/1998/Math/MathML\" display=\"inline\">"
        ),
        "{first}"
    );
    assert!(
        first.contains("<annotation encoding=\"application/x-tex\">x^2 &lt; y</annotation>"),
        "{first}"
    );
    // What pulldown-latex writes as HTML is written as XML: an operator
    // `<` escaped, `~`'s `&nbsp;` the character.
    assert!(first.contains("<mo>&lt;</mo>"), "{first}");
    assert!(
        odt.text("Object 2/content.xml")
            .contains("<mtext>\u{a0}</mtext>")
    );
    assert!(
        odt.text("Object 3/content.xml")
            .contains("display=\"block\"")
    );
    let body = odt.body();
    assert!(
        body.contains(
            "<draw:frame draw:style-name=\"Formula\" draw:name=\"Object1\" text:anchor-type=\"as-char\" draw:z-index=\"0\">\
             <draw:object xlink:href=\"./Object 1\" xlink:type=\"simple\" xlink:show=\"embed\" xlink:actuate=\"onLoad\"/>\
             <svg:desc>x^2 &lt; y</svg:desc></draw:frame>"
        ),
        "{body}"
    );
    // Display math is a centred paragraph of its own.
    assert!(
        body.contains("<text:p text:style-name=\"P1\"><draw:frame draw:style-name=\"Formula\" draw:name=\"Object3\""),
        "{body}"
    );
    assert!(
        body.contains("Bad <text:span text:style-name=\"Source_20_Text\">\\frac{1}</text:span>."),
        "{body}"
    );
    let manifest = odt.text("META-INF/manifest.xml");
    assert!(
        manifest.contains(
            "<manifest:file-entry manifest:full-path=\"Object 1/\" manifest:version=\"1.3\" \
             manifest:media-type=\"application/vnd.oasis.opendocument.formula\"/>"
        ),
        "{manifest}"
    );
    assert_eq!(
        odt.messages(),
        ["1 formula couldn't be converted to MathML and is shown as TeX"]
    );
}

#[test]
fn raw_html_is_read_and_anchors_mark_places() {
    let body = write_md(
        "<div><kbd>Ctrl</kbd> and <span>more</span></div>\n\n<a id=\"here\"></a>\n\n\
         Para with <a id=\"inline\"></a>an anchor.\n\n<a id=\"block\">\n</a>\n\n[Go](#here)\n",
    )
    .body();
    assert_eq!(
        body,
        "<text:p text:style-name=\"Text_20_body\"><text:span text:style-name=\"Source_20_Text\">Ctrl</text:span> \
         and more</text:p>\n\
         <text:p text:style-name=\"Text_20_body\"><text:bookmark text:name=\"here\"/>Para with \
         <text:bookmark text:name=\"inline\"/>an anchor.</text:p>\n\
         <text:p text:style-name=\"Text_20_body\"><text:bookmark text:name=\"block\"/>\
         <text:a xlink:type=\"simple\" xlink:href=\"#here\" text:style-name=\"Internet_20_link\" \
         text:visited-style-name=\"Visited_20_Internet_20_Link\">Go</text:a></text:p>\n"
    );
    // One that ends the document, or a note, still marks its place.
    let body =
        write_md("A[^n]\n\n[^n]: B\n\n    <a id=\"in-note\"></a>\n\n<a id=\"end\"></a>\n").body();
    assert!(
        body.contains("<text:p text:style-name=\"Footnote\"><text:bookmark text:name=\"in-note\"/></text:p>\n</text:note-body>"),
        "{body}"
    );
    assert!(
        body.ends_with(
            "<text:p text:style-name=\"Text_20_body\"><text:bookmark text:name=\"end\"/></text:p>\n"
        ),
        "{body}"
    );
}

#[test]
fn links_go_where_odf_resolves_them() {
    assert_eq!(href("other.md"), "../other.md");
    assert_eq!(href("dir/a b.md#x"), "../dir/a b.md#x");
    for kept in [
        "#top",
        "https://e.org/x",
        "mailto:a@e.org",
        "/abs/x.md",
        "C:\\x.md",
        "",
    ] {
        assert_eq!(href(kept), kept);
    }
    let body = write_md("[a](https://e.org \"T & U\") [b](b.md)\n").body();
    assert!(
        body.contains(
            "<text:a xlink:type=\"simple\" xlink:href=\"https://e.org\" office:title=\"T &amp; U\" \
             text:style-name=\"Internet_20_link\" text:visited-style-name=\"Visited_20_Internet_20_Link\">a</text:a>"
        ),
        "{body}"
    );
    assert!(body.contains("xlink:href=\"../b.md\""), "{body}");
    // A link inside a link keeps only its text.
    let text = |s: &str| Inline::Text(s.into());
    let link = |content| Inline::Link {
        url: "https://e.org".into(),
        title: None,
        content,
    };
    let doc = Document {
        blocks: vec![Block::Paragraph(vec![link(vec![
            text("a "),
            link(vec![text("b")]),
        ])])],
        ..Document::default()
    };
    let body = write_doc(&doc, Path::new(".")).body();
    assert_eq!(body.matches("<text:a ").count(), 1, "{body}");
    assert!(body.contains(">a b</text:a>"), "{body}");
}

#[test]
fn rules_and_empty_items_still_show() {
    let body = write_md("a\n\n---\n\n-\n- b\n").body();
    assert!(
        body.contains("<text:p text:style-name=\"Horizontal_20_Line\"></text:p>"),
        "{body}"
    );
    assert!(
        body.contains(
            "<text:list-item><text:p text:style-name=\"List\"></text:p>\n</text:list-item>"
        ),
        "{body}"
    );
}

/// What pandoc reads of `odt`, as JSON. `None` where pandoc isn't
/// installed (see [`installed`]).
fn pandoc_json(odt: &Path) -> Option<serde_json::Value> {
    let pandoc = installed("pandoc", find_pandoc_binary())?;
    let output = std::process::Command::new(pandoc)
        .args(["-f", "odt", "-t", "json"])
        .arg(odt)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    Some(serde_json::from_slice(&output.stdout).unwrap())
}

/// An outline of pandoc's blocks: one line a block, nested ones indented,
/// with their text.
fn outline(blocks: &serde_json::Value, depth: usize, out: &mut Vec<String>) {
    let indent = "  ".repeat(depth);
    for block in blocks.as_array().unwrap() {
        let c = &block["c"];
        match block["t"].as_str().unwrap() {
            "Header" => out.push(format!("{indent}H{} {}", c[0], inlines(&c[2]))),
            "Para" | "Plain" => out.push(format!("{indent}{}", inlines(c))),
            // Pandoc's versions differ on keeping the spaces `text:s`
            // writes: runs of them are one space here.
            "CodeBlock" => {
                let code = c[1].as_str().unwrap();
                let code = code
                    .split(' ')
                    .filter(|w| !w.is_empty())
                    .collect::<Vec<_>>();
                out.push(format!("{indent}Code {:?}", code.join(" ")));
            }
            "BlockQuote" => {
                out.push(format!("{indent}Quote"));
                outline(c, depth + 1, out);
            }
            "OrderedList" | "BulletList" => {
                let (kind, items) = match block["t"].as_str().unwrap() {
                    "OrderedList" => (format!("Ordered from {}", c[0][0]), &c[1]),
                    _ => ("Bullets".to_string(), c),
                };
                out.push(format!("{indent}{kind}"));
                for item in items.as_array().unwrap() {
                    out.push(format!("{indent}- item"));
                    outline(item, depth + 1, out);
                }
            }
            "Table" => {
                out.push(format!("{indent}Table"));
                let mut rows = Vec::new();
                collect_rows(c, &mut rows);
                for row in rows {
                    out.push(format!("{indent}| {}", row.join(" | ")));
                }
            }
            "HorizontalRule" => out.push(format!("{indent}Rule")),
            other => out.push(format!("{indent}{other}")),
        }
    }
}

/// The rows of a pandoc table's JSON, each cell's text.
fn collect_rows(value: &serde_json::Value, rows: &mut Vec<Vec<String>>) {
    match value {
        serde_json::Value::Array(items) => {
            // A row: [attr, [cell…]], each cell [attr, align, rowspan, colspan, blocks].
            if let [attr, cells] = items.as_slice()
                && attr.is_array()
                && cells.as_array().is_some_and(|cells| {
                    !cells.is_empty()
                        && cells
                            .iter()
                            .all(|cell| cell.as_array().is_some_and(|c| c.len() == 5))
                })
            {
                let cells = cells.as_array().unwrap();
                rows.push(
                    cells
                        .iter()
                        .map(|cell| {
                            let mut lines = Vec::new();
                            outline(&cell[4], 0, &mut lines);
                            lines.join(" / ")
                        })
                        .collect(),
                );
                return;
            }
            items.iter().for_each(|item| collect_rows(item, rows));
        }
        serde_json::Value::Object(map) => map.values().for_each(|v| collect_rows(v, rows)),
        _ => {}
    }
}

/// Pandoc's inlines as text, styles marked as Markdown marks them.
fn inlines(value: &serde_json::Value) -> String {
    let mut out = String::new();
    for inline in value.as_array().unwrap() {
        let c = &inline["c"];
        match inline["t"].as_str().unwrap() {
            "Str" => out.push_str(c.as_str().unwrap()),
            "Space" | "SoftBreak" => out.push(' '),
            "LineBreak" => out.push_str("\\n"),
            "Emph" => out.push_str(&format!("*{}*", inlines(c))),
            "Strong" => out.push_str(&format!("**{}**", inlines(c))),
            "Strikeout" => out.push_str(&format!("~~{}~~", inlines(c))),
            "Superscript" => out.push_str(&format!("^{}^", inlines(c))),
            "Subscript" => out.push_str(&format!("~{}~", inlines(c))),
            "Code" => out.push_str(&format!("`{}`", c[1].as_str().unwrap())),
            "Math" => out.push_str(&format!("${}$", c[1].as_str().unwrap())),
            "Link" => out.push_str(&format!(
                "[{}]({})",
                inlines(&c[1]),
                c[2][0].as_str().unwrap()
            )),
            "Image" => out.push_str(&format!(
                "![{}]({})",
                inlines(&c[1]),
                c[2][0].as_str().unwrap()
            )),
            "Note" => {
                let mut lines = Vec::new();
                outline(c, 0, &mut lines);
                out.push_str(&format!("[^{}]", lines.join(" / ")));
            }
            "Span" | "Quoted" | "Cite" | "Underline" | "SmallCaps" => {
                let content = if inline["t"] == "Span" {
                    &c[1]
                } else {
                    c.as_array().unwrap().last().unwrap()
                };
                out.push_str(&inlines(content));
            }
            other => out.push_str(&format!("<{other}>")),
        }
    }
    out
}

/// A document of most of what the writer writes, with its image, in `dir`.
fn sample(dir: &Path) -> PathBuf {
    std::fs::write(dir.join("pic.png"), png(40, 20)).unwrap();
    let md = dir.join("sample.md");
    std::fs::write(
        &md,
        "---\ntitle: Sample\nauthor: Ann\n---\n\n# One\n\n\
         Text with *em*, **strong**, ~~gone~~, x^2^, H~2~O, `co  de`, [a link](https://e.org) \
         and $x^2$.[^n]\n\n\
         ## Two\n\n> Quoted *text*.\n\n\
         3. three\n4. four\n   - nested\n\n\
         ```\nfn  main() {\n}\n```\n\n\
         | a | b |\n|:-:|--:|\n| 1 | 2 |\n\n\
         ---\n\n![alt](pic.png)\n\n$$\\frac{1}{2}$$\n\nLast[^n].\n\n\
         [^n]: The note.\n",
    )
    .unwrap();
    md
}

/// The ODT of [`sample`], next to it.
fn sample_odt(dir: &Path) -> PathBuf {
    let md = sample(dir);
    let doc = markdown::read(&std::fs::read_to_string(&md).unwrap());
    let (bytes, warnings) = write_on(&doc, dir, Page::for_paper("a4")).unwrap();
    assert_eq!(warnings, []);
    let out = dir.join("sample.odt");
    std::fs::write(&out, bytes).unwrap();
    out
}

/// Pandoc, reading the file back, finds its text and structure. It
/// reads no rules, and no references to notes (`text:note-ref`), so
/// they're not checked here.
#[test]
fn pandoc_reads_back_the_text_and_structure() {
    let dir = tempfile::tempdir().unwrap();
    let odt = sample_odt(dir.path());
    let Some(json) = pandoc_json(&odt) else {
        return;
    };
    let mut lines = Vec::new();
    outline(&json["blocks"], 0, &mut lines);
    let expected = [
        "Sample",
        "Ann",
        "H1 One",
        "Text with *em*, **strong**, ~~gone~~, x^2^, H~2~O, `co de`, [a link](https://e.org) \
         and $x^{2}$.[^The note.]",
        "H2 Two",
        "Quote",
        "  Quoted *text*.",
        "Ordered from 3",
        "- item",
        "  three",
        "- item",
        "  four",
        "  Bullets",
        "  - item",
        "    nested",
        "Code \"fn main() {\\n}\"",
        "Table",
        "| a | b",
        "| 1 | 2",
        "$\\frac{1}{2}$",
    ];
    // In order, with what pandoc makes of the rest between them.
    let mut rest = lines.iter();
    for line in expected {
        assert!(
            rest.any(|read| read == line),
            "{line:?} in order in\n{}",
            lines.join("\n")
        );
    }
    assert!(
        lines
            .iter()
            .any(|line| line.starts_with("![") && line.ends_with("](Pictures/1.png)")),
        "{}",
        lines.join("\n")
    );
}

/// macOS's own reader of ODT (TextEdit's) finds the text too.
#[cfg(target_os = "macos")]
#[test]
fn textutil_reads_back_the_text() {
    let dir = tempfile::tempdir().unwrap();
    let odt = sample_odt(dir.path());
    let output = std::process::Command::new("textutil")
        .args(["-convert", "txt", "-stdout"])
        .arg(&odt)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let text = String::from_utf8(output.stdout).unwrap();
    let lines: Vec<&str> = text
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .collect();
    let expected = ["Sample", "Ann", "One"];
    assert_eq!(&lines[..3], expected, "{text}");
    // It shows a formula's TeX and an image's alt text, from `svg:desc`,
    // but not the notes.
    let mut from = 0;
    for expected in [
        "Text with em, strong, gone, x2, H2O, co  de, a link and x^2.1",
        "Two",
        "Quoted text.",
        "three",
        "four",
        "nested",
        "fn  main() {",
        "}",
        "a",
        "b",
        "1",
        "2",
        "alt",
        "\\frac{1}{2}",
        "Last1.",
    ] {
        let at = text[from..]
            .find(expected)
            .unwrap_or_else(|| panic!("{expected:?} after {from} in {text}"));
        from += at + expected.len();
    }
}

//! MOBI → [`Document`]. A MOBI book is a Palm database (see [`pdb`]) whose
//! text is one HTML file in Mobipocket's dialect: `<mbp:pagebreak/>`
//! between chapters, `<img recindex="00001">` naming image records, and
//! `<a filepos="…">` links counting bytes into the text. That markup is
//! rewritten as plain HTML and read with the HTML reader; images are
//! extracted to a temporary folder, as an EPUB's are, and the metadata
//! comes from the EXTH header.
//!
//! KF8 (AZW3), alone or in a joint MOBI/KF8 book as KindleGen and calibre
//! write them, is read from its text flow: each part's page is stored
//! with its content after it, in reading order, so the HTML reader reads
//! them as they come, once each page's `<head>` is dropped. `kindle:embed`
//! images are found as `recindex` ones are; `kindle:pos` links keep only
//! their text.
//!
//! DRM-protected books are refused with a message saying so.

#[cfg(test)]
mod build;
mod huff;
mod palmdoc;
mod pdb;

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

use scraper::Html;

use super::epub::Book;
use super::{html, walk};
use crate::converter::document::native::ast::{Block, Document, Inline, Meta, inline_text};
use crate::converter::document::native::write::{self, HeadingIds};
use pdb::Mobi;

/// EXTH record types (MobileRead wiki).
const EXTH_AUTHOR: u32 = 100;
const EXTH_DESCRIPTION: u32 = 103;
const EXTH_DATE: u32 = 106;
const EXTH_COVER: u32 = 201;
const EXTH_TITLE: u32 = 503;
const EXTH_LANGUAGE: u32 = 524;

/// An image's URL until the reader knows its file: the 1-based index
/// `recindex` and `kindle:embed` give it.
const IMAGE: &str = "mobi:image:";
/// Prefix of a link into the book: the `filepos` it names, or nothing for
/// one that can't go anywhere. Settled by [`walk::resolve_links`].
const INTERNAL: char = '\u{1}';
/// Where `filepos` links point in the rewritten markup, before the reader
/// turns them into [`INTERNAL`] ones.
const FILEPOS: &str = "#filepos";

/// Tags looked past, between where a link points and a heading, before
/// deciding it doesn't point at one.
const MAX_TAGS_BEFORE_HEADING: usize = 32;

pub fn read(path: &Path) -> Result<Book, String> {
    let data =
        std::fs::read(path).map_err(|e| format!("Failed to read {}: {e}", path.display()))?;
    let mobi = Mobi::parse(&data)?;
    let text = mobi.text()?;
    let markup = mobi.markup(&text);
    let markup = if mobi.is_kf8() {
        rewrite(&drop_heads(markup))
    } else {
        rewrite(markup)
    };

    let dir = tempfile::tempdir().map_err(|e| format!("Failed to create temp dir: {e}"))?;
    let images = extract_images(&mobi, &markup.images, dir.path())?;
    let cover = mobi
        .exth_number(EXTH_COVER)
        .and_then(|offset| usize::try_from(offset).ok()?.checked_add(1))
        .and_then(|recindex| extract_image(&mobi, recindex, dir.path()).transpose())
        .transpose()?;

    let mut html = mobi.encoding.decode(&markup.html);
    // Stray control characters (record separators, NULs) aren't text.
    html.retain(|c| !c.is_control() || matches!(c, '\t' | '\n' | '\r'));
    let mut blocks = html::read_book_page(&html);
    if blocks.is_empty() {
        return Err("The MOBI book has no readable text".to_string());
    }
    localize(&mut blocks, &images);
    // A paragraph of nothing but an image that's gone (a KF8 cover page's
    // SVG) would be an empty one.
    blocks.retain(|block| !matches!(block, Block::Paragraph(content) if content.is_empty()));
    let headings = if markup.targets.is_empty() {
        HashMap::new()
    } else {
        heading_slugs(&html, &blocks)
    };
    walk::resolve_links(&mut blocks, INTERNAL, &mut |target, _| {
        let id = markup.targets.get(&target.parse().ok()?)?;
        headings.get(id).cloned()
    });

    let full_name = mobi
        .full_name
        .as_deref()
        .map(|name| name.trim_matches(|c: char| c.is_whitespace() || c.is_control()))
        .filter(|name| !name.is_empty())
        .map(str::to_string);
    let meta = Meta {
        title: mobi.exth_text(EXTH_TITLE).next().or(full_name),
        authors: mobi.exth_text(EXTH_AUTHOR).collect(),
        lang: mobi.exth_text(EXTH_LANGUAGE).next(),
        date: mobi.exth_text(EXTH_DATE).next(),
        description: mobi
            .exth_text(EXTH_DESCRIPTION)
            .next()
            .map(|d| html::text_of(&d))
            .filter(|d| !d.is_empty()),
        cover: cover.map(|path| path.to_string_lossy().into_owned()),
        notes: Vec::new(),
    };
    Ok(Book {
        doc: Document { meta, blocks },
        dir,
    })
}

/// The book's markup made plain HTML, and what the reader needs of it.
struct Markup {
    html: Vec<u8>,
    /// The `recindex` of every image the text shows.
    images: HashSet<usize>,
    /// For a `filepos` pointing at a heading, the id the heading was given.
    targets: HashMap<usize, String>,
}

/// Rewrites Mobipocket's markup in `text` as plain HTML: `mbp:` tags are
/// dropped, images get an [`IMAGE`] `src`, `filepos` links an `href`, and
/// a heading a link points at an `id`. What's added comes first in its
/// tag, so it wins over an attribute of the same name already there.
fn rewrite(text: &[u8]) -> Markup {
    let mut positions: Vec<usize> = tags(text)
        .filter_map(|tag| tag.attr("filepos").and_then(number))
        .collect();
    positions.sort_unstable();
    positions.dedup();
    // Each heading's id is the first position pointing at it.
    let mut heading_ids: HashMap<usize, String> = HashMap::new();
    let mut targets = HashMap::new();
    for position in positions {
        if let Some(heading) = heading_at(text, position) {
            let id = heading_ids
                .entry(heading)
                .or_insert_with(|| format!("filepos{position}"));
            targets.insert(position, id.clone());
        }
    }

    let mut html = Vec::with_capacity(text.len() + text.len() / 8);
    let mut images = HashSet::new();
    let mut copied = 0;
    for tag in tags(text) {
        html.extend_from_slice(&text[copied..tag.start]);
        copied = tag.end;
        let added = if tag.name.starts_with("mbp:") || tag.name.starts_with("/mbp:") {
            continue;
        } else if let Some(id) = heading_ids.get(&tag.start) {
            format!(" id=\"{id}\"")
        } else if let Some(position) = tag.attr("filepos").and_then(number) {
            format!(" href=\"{FILEPOS}{position}\"")
        } else if tag.name == "img"
            && let Some(recindex) = ["hirecindex", "recindex", "lowrecindex"]
                .iter()
                .find_map(|name| tag.attr(name).and_then(number))
        {
            images.insert(recindex);
            format!(" src=\"{IMAGE}{recindex}\"")
        } else if tag.name == "img"
            && let Some(recindex) = tag.attr("src").and_then(kindle_embed)
        {
            images.insert(recindex);
            format!(" src=\"{IMAGE}{recindex}\"")
        } else {
            String::new()
        };
        html.extend_from_slice(&text[tag.start..tag.name_end]);
        html.extend_from_slice(added.as_bytes());
        html.extend_from_slice(&text[tag.name_end..tag.end]);
    }
    html.extend_from_slice(&text[copied..]);
    Markup {
        html,
        images,
        targets,
    }
}

/// A non-negative number written in decimal, as `filepos` and `recindex`
/// are (`0000012345`).
fn number(value: &[u8]) -> Option<usize> {
    std::str::from_utf8(value).ok()?.trim().parse().ok()
}

/// The image a KF8 `src="kindle:embed:0001?mime=image/jpeg"` names, in
/// base 32, counted from 1 as `recindex` is.
fn kindle_embed(src: &[u8]) -> Option<usize> {
    let rest = src.strip_prefix(b"kindle:embed:")?;
    let digits = rest.split(|&b| b == b'?').next()?;
    usize::from_str_radix(std::str::from_utf8(digits).ok()?, 32).ok()
}

/// The start of the heading tag `position` points at: the first tag met
/// there, past whitespace and other tags, but before any text. A position
/// inside a tag points at that tag.
fn heading_at(text: &[u8], position: usize) -> Option<usize> {
    let mut at = position.min(text.len());
    if let Some(open) = text[..at].iter().rposition(|&b| b == b'<')
        && !text[open..at].contains(&b'>')
    {
        at = open;
    }
    for _ in 0..MAX_TAGS_BEFORE_HEADING {
        while text.get(at).is_some_and(u8::is_ascii_whitespace) {
            at += 1;
        }
        let tag = tag_at(text, at)?;
        if matches!(tag.name.as_str(), "h1" | "h2" | "h3" | "h4" | "h5" | "h6") {
            return Some(at);
        }
        at = tag.end;
    }
    None
}

/// A tag in the markup, read loosely: Mobipocket's markup is often not
/// well-formed.
struct Tag<'a> {
    start: usize,
    /// Just past the name, where attributes are added.
    name_end: usize,
    /// Just past the `>`.
    end: usize,
    /// In lowercase, with `/` before it for an end tag; `!` for a comment
    /// or declaration.
    name: String,
    attrs: Vec<(String, &'a [u8])>,
}

impl Tag<'_> {
    fn attr(&self, name: &str) -> Option<&[u8]> {
        self.attrs.iter().find(|(n, _)| n == name).map(|(_, v)| *v)
    }
}

/// The tags in `text`, in order.
fn tags(text: &[u8]) -> impl Iterator<Item = Tag<'_>> {
    let mut at = 0;
    std::iter::from_fn(move || {
        loop {
            at += text.get(at..)?.iter().position(|&b| b == b'<')?;
            match tag_at(text, at) {
                Some(tag) => {
                    at = tag.end;
                    return Some(tag);
                }
                None => at += 1,
            }
        }
    })
}

/// The tag starting at `start`, if a `<` there starts one.
fn tag_at(text: &[u8], start: usize) -> Option<Tag<'_>> {
    let rest = text.get(start..)?.strip_prefix(b"<")?;
    let find = |from: usize, needle: &[u8]| {
        text.get(from..)?
            .windows(needle.len())
            .position(|w| w == needle)
            .map(|i| from + i + needle.len())
    };
    if rest.starts_with(b"!") || rest.starts_with(b"?") {
        let close: &[u8] = if rest.starts_with(b"!--") {
            b"-->"
        } else {
            b">"
        };
        return Some(Tag {
            start,
            name_end: start + 1,
            end: find(start + 1, close).unwrap_or(text.len()),
            name: "!".to_string(),
            attrs: Vec::new(),
        });
    }
    let is_space = |b: &u8| b.is_ascii_whitespace();
    let name_length = rest
        .iter()
        .enumerate()
        .take_while(|&(i, b)| !is_space(b) && *b != b'>' && (i == 0 || *b != b'/'))
        .count();
    let name = &rest[..name_length];
    let first = name.iter().find(|&&b| b != b'/')?;
    if !first.is_ascii_alphabetic() {
        return None;
    }
    let name_end = start + 1 + name_length;
    let mut at = name_end;
    let mut attrs = Vec::new();
    loop {
        while text.get(at).is_some_and(|b| is_space(b) || *b == b'/') {
            at += 1;
        }
        match text.get(at) {
            None => break,
            Some(b'>') => {
                at += 1;
                break;
            }
            Some(_) => {}
        }
        let attr_start = at;
        while text
            .get(at)
            .is_some_and(|b| !is_space(b) && !b"=>/".contains(b))
        {
            at += 1;
        }
        let attr_name = String::from_utf8_lossy(&text[attr_start..at]).to_ascii_lowercase();
        let mut value: &[u8] = &[];
        let after_name = at;
        while text.get(at).is_some_and(is_space) {
            at += 1;
        }
        if text.get(at) == Some(&b'=') {
            at += 1;
            while text.get(at).is_some_and(is_space) {
                at += 1;
            }
            match text.get(at) {
                Some(&quote @ (b'"' | b'\'')) => {
                    let close = text[at + 1..]
                        .iter()
                        .position(|&b| b == quote)
                        .map_or(text.len(), |i| at + 1 + i);
                    value = &text[at + 1..close];
                    at = (close + 1).min(text.len());
                }
                _ => {
                    let value_start = at;
                    while text.get(at).is_some_and(|b| !is_space(b) && *b != b'>') {
                        at += 1;
                    }
                    value = &text[value_start..at];
                    // `recindex=00001/>`: the slash closes the tag.
                    if let Some(trimmed) = value.strip_suffix(b"/") {
                        value = trimmed;
                    }
                }
            }
        } else {
            at = after_name;
        }
        // A name is empty only for a stray `=`, which the value took.
        if !attr_name.is_empty() {
            attrs.push((attr_name, value));
        }
    }
    Some(Tag {
        start,
        name_end,
        end: at,
        name: String::from_utf8_lossy(name).to_ascii_lowercase(),
        attrs,
    })
}

/// A KF8 book's parts, each a page with its content after it. Each page
/// has its own `<head>`, which the HTML reader would read as text once
/// inside the first page's body, so it's dropped. A `<head>` left open
/// is kept, rather than losing the rest of the book.
fn drop_heads(flow: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(flow.len());
    let mut copied = 0;
    let mut head = None;
    for tag in tags(flow) {
        match (tag.name.as_str(), head) {
            ("head", None) if flow[tag.start..tag.end].ends_with(b"/>") => {
                out.extend_from_slice(&flow[copied..tag.start]);
                copied = tag.end;
            }
            ("head", None) => head = Some(tag.start),
            ("/head", Some(start)) => {
                out.extend_from_slice(&flow[copied..start]);
                copied = tag.end;
                head = None;
            }
            _ => {}
        }
    }
    out.extend_from_slice(&flow[copied..]);
    out
}

/// Writes each image the text shows into `dir`, by `recindex`. An image
/// record that's missing or not an image is left out: its `<img>` becomes
/// its alt text.
fn extract_images(
    mobi: &Mobi,
    recindexes: &HashSet<usize>,
    dir: &Path,
) -> Result<HashMap<usize, PathBuf>, String> {
    let mut images = HashMap::new();
    for &recindex in recindexes {
        if let Some(path) = extract_image(mobi, recindex, dir)? {
            images.insert(recindex, path);
        }
    }
    Ok(images)
}

fn extract_image(mobi: &Mobi, recindex: usize, dir: &Path) -> Result<Option<PathBuf>, String> {
    let Some(data) = mobi.image(recindex) else {
        return Ok(None);
    };
    let Some(extension) = ::image::guess_format(data)
        .ok()
        .and_then(|format| format.extensions_str().first().copied())
    else {
        return Ok(None);
    };
    let path = dir.join(format!("{recindex:05}.{extension}"));
    std::fs::write(&path, data).map_err(|e| format!("Failed to extract an image: {e}"))?;
    Ok(Some(path))
}

/// Points images at their extracted files (or makes them their alt text,
/// if they have one) and marks links into the book for
/// [`walk::resolve_links`]: a `filepos` one with its position, any other
/// without a scheme with nothing, since nothing in the book can be its
/// target.
fn localize(blocks: &mut [Block], images: &HashMap<usize, PathBuf>) {
    walk::for_each_inlines(blocks, &mut |inlines| {
        inlines.retain(|inline| match inline {
            Inline::Image { url, alt, .. } => {
                !alt.is_empty() || is_web_image(url) || image_file(url, images).is_some()
            }
            _ => true,
        });
        for inline in inlines.iter_mut() {
            match inline {
                Inline::Image { url, alt, .. } if !is_web_image(url) => {
                    match image_file(url, images) {
                        Some(path) => *url = path.to_string_lossy().into_owned(),
                        None => *inline = Inline::Text(std::mem::take(alt)),
                    }
                }
                Inline::Link { url, .. } if !is_web_link(url) => {
                    let position = url.strip_prefix(FILEPOS).unwrap_or("");
                    *url = format!("{INTERNAL}{position}");
                }
                _ => {}
            }
        }
    });
}

/// The extracted file of an [`IMAGE`] URL.
fn image_file<'a>(url: &str, images: &'a HashMap<usize, PathBuf>) -> Option<&'a PathBuf> {
    let recindex: usize = url.strip_prefix(IMAGE)?.parse().ok()?;
    images.get(&recindex)
}

/// A remote or inline image (`http:`, `https:`, `data:`), which needs no
/// file. Every other image URL, including `file:` and Windows `C:\…` paths,
/// must resolve inside the book.
fn is_web_image(url: &str) -> bool {
    let scheme = url.split_once(':').map(|(s, _)| s.to_ascii_lowercase());
    matches!(scheme.as_deref(), Some("http" | "https" | "data"))
}

/// A URL that names a scheme other than `kindle:` or `file:` (`https:`,
/// `mailto:`, …), as opposed to one into the book.
fn is_web_link(url: &str) -> bool {
    let trimmed = url.trim_start();
    let head = trimmed.split(['/', '?', '#']).next().unwrap_or("");
    let Some((scheme, _)) = head.split_once(':') else {
        return false;
    };
    !scheme.is_empty()
        && !scheme.eq_ignore_ascii_case("kindle")
        && !scheme.eq_ignore_ascii_case("file")
        && !trimmed.starts_with(IMAGE)
}

/// The slug the writers will give each heading with an id in `html`, by
/// that id. The reader's headings pair up with the markup's by position
/// when the counts agree (the reader drops empty ones), otherwise by text.
fn heading_slugs(html: &str, blocks: &[Block]) -> HashMap<String, String> {
    let page = Html::parse_document(html);
    let marked: Vec<(String, Option<String>)> = page
        .root_element()
        .descendants()
        .filter_map(scraper::ElementRef::wrap)
        .filter(|el| matches!(el.value().name(), "h1" | "h2" | "h3" | "h4" | "h5" | "h6"))
        .map(|el| {
            let text = el.text().collect::<String>();
            let text = text.split_whitespace().collect::<Vec<_>>().join(" ");
            (text, el.value().id().map(str::to_string))
        })
        .collect();
    let mut ids = HeadingIds::default();
    let mut read = Vec::new();
    write::for_each_heading(blocks, &[], &mut |_, content| {
        read.push((inline_text(content), ids.next(content)));
    });

    let mut slugs = HashMap::new();
    for (i, (text, slug)) in read.iter().enumerate() {
        let id = if marked.len() == read.len() {
            marked[i].1.as_ref()
        } else {
            marked
                .iter()
                .find(|(marked_text, _)| marked_text == text.trim())
                .and_then(|(_, id)| id.as_ref())
        };
        if let Some(id) = id {
            slugs.entry(id.clone()).or_insert_with(|| slug.clone());
        }
    }
    slugs
}

#[cfg(test)]
mod tests {
    use super::build::{self, Compression};
    use super::*;
    use crate::converter::document::native::{convert, read::epub};

    /// A 2×2 PNG.
    fn png() -> Vec<u8> {
        let mut png = Vec::new();
        ::image::RgbImage::new(2, 2)
            .write_to(
                &mut std::io::Cursor::new(&mut png),
                ::image::ImageFormat::Png,
            )
            .unwrap();
        png
    }

    /// `html` with each `filepos=XXXXXXXXXX`, in turn, pointing at the next
    /// `@` (which is removed): the byte offset a link names.
    fn with_positions(html: &str) -> Vec<u8> {
        let mut out = html.to_string();
        while let Some(link) = out.find("filepos=XXXXXXXXXX") {
            let target = out.find('@').expect("a target for each link");
            out.remove(target);
            let digits = link - usize::from(target < link) + 8;
            out.replace_range(digits..digits + 10, &format!("{target:010}"));
        }
        out.into_bytes()
    }

    const CHAPTERS: &str = "<html><head><guide><reference type=\"toc\" title=\"Contents\" \
        filepos=XXXXXXXXXX /></guide></head><body>\
        @<p>Contents: <a filepos=XXXXXXXXXX>Chapter Two</a>, \
        <a href=\"https://example.org\">the web</a>.</p><mbp:pagebreak/>\
        <h1>Chapter One</h1><p>It was a <b>dark</b> night — or so “they” said.</p>\
        <p><img recindex=\"00001\" alt=\"A map\" /> <img recindex=\"00003\" alt=\"Broken\" /> \
        <img recindex=\"00009\" alt=\"Missing\" /></p><mbp:pagebreak/>\
        @<div><h2>Chapter Two</h2></div><p>The end. Café, naïve, 日本語.</p>\
        </body></html>";

    fn exth_text(kind: u32, text: &str) -> (u32, Vec<u8>) {
        (kind, text.as_bytes().to_vec())
    }

    fn book() -> build::Book {
        build::Book {
            html: with_positions(CHAPTERS),
            exth: vec![
                exth_text(EXTH_TITLE, "The Night"),
                exth_text(EXTH_AUTHOR, "Ann Author"),
                exth_text(EXTH_AUTHOR, "Bo Writer"),
                exth_text(EXTH_LANGUAGE, "en"),
                exth_text(EXTH_DESCRIPTION, "<p>A <i>dark</i> tale.</p>"),
                (EXTH_COVER, 1u32.to_be_bytes().to_vec()),
            ],
            images: vec![png(), png(), b"not an image".to_vec()],
            ..build::Book::default()
        }
    }

    fn write_book(book: &build::Book) -> (tempfile::TempDir, PathBuf) {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("night.mobi");
        std::fs::write(&path, book.bytes()).unwrap();
        (dir, path)
    }

    fn images(doc: &Document) -> Vec<String> {
        let mut urls = Vec::new();
        let mut blocks = doc.blocks.clone();
        walk::for_each_inlines(&mut blocks, &mut |inlines| {
            for inline in inlines.iter() {
                if let Inline::Image { url, .. } = inline {
                    urls.push(url.clone());
                }
            }
        });
        urls
    }

    #[test]
    fn reads_text_headings_images_and_metadata() {
        for compression in [Compression::None, Compression::PalmDoc, Compression::Huff] {
            let (_dir, path) = write_book(&build::Book {
                compression,
                ..book()
            });
            let book = read(&path).unwrap();
            let meta = &book.doc.meta;
            assert_eq!(meta.title.as_deref(), Some("The Night"));
            assert_eq!(meta.authors, ["Ann Author", "Bo Writer"]);
            assert_eq!(meta.lang.as_deref(), Some("en"));
            assert_eq!(meta.description.as_deref(), Some("A dark tale."));
            // The cover is the image at offset 1: recindex 2.
            assert!(meta.cover.as_deref().unwrap().ends_with("00002.png"));

            let md = write::markdown::write(&book.doc);
            assert!(md.contains("# Chapter One"), "{md}");
            assert!(md.contains("## Chapter Two"), "{md}");
            assert!(
                md.contains("It was a **dark** night — or so “they” said."),
                "{md}"
            );
            assert!(md.contains("The end. Café, naïve, 日本語."), "{md}");
            assert!(!md.contains("pagebreak"), "{md}");
            // An image record that isn't one, or isn't there, is alt text.
            assert!(md.contains(") Broken Missing"), "{md}");
            let images = images(&book.doc);
            assert_eq!(images.len(), 1, "{images:?}");
            let image = Path::new(&images[0]);
            assert!(image.starts_with(book.dir.path()) && image.is_file());
        }
    }

    #[test]
    fn filepos_links_reach_the_heading_they_point_at() {
        let (_dir, path) = write_book(&book());
        let md = write::markdown::write(&read(&path).unwrap().doc);
        assert!(
            md.contains("Contents: [Chapter Two](#chapter-two), [the web](https://example.org)."),
            "{md}"
        );
    }

    #[test]
    fn links_to_anything_but_a_heading_keep_their_text() {
        let html = with_positions(
            "<body><p>See <a filepos=XXXXXXXXXX>the note</a>, <a filepos=12>a tag</a> \
             and <a href=\"other.html\">elsewhere</a>.</p><p>@The note.</p></body>",
        );
        let (_dir, path) = write_book(&build::Book {
            html,
            ..build::Book::default()
        });
        let md = write::markdown::write(&read(&path).unwrap().doc);
        assert!(md.contains("See the note, a tag and elsewhere."), "{md}");
    }

    #[test]
    fn cp1252_books_and_the_full_name_as_title() {
        let (_dir, path) = write_book(&build::Book {
            html: b"<body><p>\x93caf\xe9\x94 \x80</p></body>".to_vec(),
            utf8: false,
            full_name: "Old Book".to_string(),
            ..build::Book::default()
        });
        let book = read(&path).unwrap();
        assert_eq!(book.doc.meta.title.as_deref(), Some("Old Book"));
        let md = write::markdown::write(&book.doc);
        assert!(md.contains("“café” €"), "{md}");
    }

    #[test]
    fn reads_kf8_books_from_their_text_flow() {
        let html = "<?xml version=\"1.0\"?><html><head><title>Part 1</title></head>\
            <body aid=\"0\"></body></html><div><h1>One</h1><p>First \
            <img src=\"kindle:embed:0001?mime=image/png\" alt=\"pic\"/></p></div>\
            <html><head><title>Part 2</title></head><body></body></html>\
            <div><h1>Two</h1><p>Second, <a href=\"kindle:pos:fid:0000:off:0000000000\">back</a>.</p></div>";
        let (_dir, path) = write_book(&build::Book {
            html: html.as_bytes().to_vec(),
            kf8_flows: Some(vec!["p { color: red }".to_string()]),
            images: vec![png()],
            ..build::Book::default()
        });
        let book = read(&path).unwrap();
        let md = write::markdown::write(&book.doc);
        assert!(md.contains("# One\n\nFirst ![pic]("), "{md}");
        assert!(md.contains("# Two\n\nSecond, back."), "{md}");
        assert!(!md.contains("Part") && !md.contains("color"), "{md}");
        assert!(Path::new(&images(&book.doc)[0]).is_file());
    }

    #[test]
    fn joint_books_are_read_from_their_kf8_part() {
        // The images are stored once, in the MOBI part, and KF8 counts
        // them first.
        let mobi = build::Book {
            html: b"<body><p><font size=\"6\"><b>Flattened</b></font></p></body>".to_vec(),
            exth: vec![exth_text(EXTH_TITLE, "MOBI part")],
            images: vec![b"GIF89a, not an image".to_vec(), png()],
            ..build::Book::default()
        };
        let kf8 = build::Book {
            html: b"<html><head><title>t</title></head><body></body></html>\
                <h1>Heading</h1><p><img src=\"kindle:embed:0002\" alt=\"pic\"/></p>\
                <p><img src=\"kindle:flow:0002?mime=image/svg+xml\"/></p>"
                .to_vec(),
            kf8_flows: Some(vec!["<svg/>".to_string()]),
            exth: vec![exth_text(EXTH_TITLE, "KF8 part")],
            ..build::Book::default()
        };
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("joint.mobi");
        std::fs::write(&path, build::joint(&mobi, &kf8)).unwrap();
        let book = read(&path).unwrap();
        assert_eq!(book.doc.meta.title.as_deref(), Some("KF8 part"));
        let md = write::markdown::write(&book.doc);
        assert!(md.contains("# Heading\n\n![pic]("), "{md}");
        assert!(!md.contains("Flattened"), "{md}");
        // The SVG cover page's image is gone, and its paragraph with it.
        assert_eq!(book.doc.blocks.len(), 2, "{:?}", book.doc.blocks);
        assert!(Path::new(&images(&book.doc)[0]).is_file());
    }

    #[test]
    fn kf8_pages_lose_their_heads_but_an_open_one_is_kept() {
        let flow = b"<html><head><title>A</title></head><body></body></html><p>x</p>\
            <html><HEAD><title>B</title></HEAD><p>y</p><head><title>C";
        assert_eq!(
            drop_heads(flow),
            b"<html><body></body></html><p>x</p><html><p>y</p><head><title>C"
        );
    }

    #[test]
    fn kf8_self_closing_head_does_not_swallow_following_chapter() {
        let html = "<html><head/><body><h1>One</h1><p>Kept</p></body></html>\
            <html><head><title>2</title></head><body><h1>Two</h1></body></html>";
        assert_eq!(
            drop_heads(html.as_bytes()),
            b"<html><body><h1>One</h1><p>Kept</p></body></html>\
              <html><body><h1>Two</h1></body></html>"
        );
        let (_dir, path) = write_book(&build::Book {
            html: html.as_bytes().to_vec(),
            kf8_flows: Some(vec![]),
            ..build::Book::default()
        });
        let md = write::markdown::write(&read(&path).unwrap().doc);
        assert!(md.contains("# One\n\nKept"), "{md}");
        assert!(md.contains("# Two"), "{md}");
        assert!(!md.contains("<title>"), "{md}");
    }

    #[test]
    fn rejects_local_file_and_windows_path_urls() {
        let html = "<body>\
            <p><img src=\"file:///etc/passwd\" alt=\"pic\"/> \
            <img src=\"C:\\secret.png\" alt=\"win\"/> \
            <img src=\"KINDLE:embed:0001\" alt=\"upper\"/> \
            <img src=\"https://example.org/ok.png\" alt=\"remote\"/></p>\
            <p><a href=\"file:///etc/passwd\">secret</a> \
            <a href=\"KINDLE:pos:fid:0000:off:0000000000\">pos</a> \
            <a href=\"https://example.org\">web</a></p>\
            </body>";
        let (_dir, path) = write_book(&build::Book {
            html: html.as_bytes().to_vec(),
            ..build::Book::default()
        });
        let book = read(&path).unwrap();
        assert_eq!(images(&book.doc), vec!["https://example.org/ok.png"]);
        let md = write::markdown::write(&book.doc);
        assert!(!md.contains("file:///etc/passwd"), "{md}");
        assert!(!md.contains("C:\\secret.png"), "{md}");
        assert!(!md.contains("KINDLE:"), "{md}");
        assert!(
            md.contains("pic win upper ![remote](https://example.org/ok.png)"),
            "{md}"
        );
        assert!(md.contains("secret pos [web](https://example.org)"), "{md}");
    }

    #[test]
    fn drm_protected_books_say_so() {
        let (_dir, path) = write_book(&build::Book {
            encryption: 2,
            ..book()
        });
        let error = read(&path).err().expect("a DRM error");
        assert!(error.contains("protected with DRM"), "{error}");
    }

    #[test]
    fn damaged_files_are_errors_not_panics() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("bad.mobi");
        let read_bytes = |data: &[u8]| {
            std::fs::write(&path, data).unwrap();
            read(&path).err()
        };
        assert_eq!(
            read_bytes(b"not a book").as_deref(),
            Some("Not a MOBI book")
        );
        let data = book().bytes();
        // Cut off within its record list, its header and its text.
        for length in [100, 200, 400] {
            let error = read_bytes(&data[..length]).expect("an error");
            assert!(error.starts_with("The MOBI book is damaged"), "{error}");
        }
        // Cut off anywhere, or any byte of the headers changed: never a panic.
        for length in 0..data.len() {
            read_bytes(&data[..length]);
        }
        for at in 0..600.min(data.len()) {
            for value in [0x00, 0x7f, 0xff] {
                let mut damaged = data.clone();
                damaged[at] = value;
                read_bytes(&damaged);
            }
        }
    }

    #[test]
    fn converts_to_markdown_with_its_images_beside_it() {
        let (dir, path) = write_book(&book());
        let out_dir = dir.path().join("out");
        std::fs::create_dir(&out_dir).unwrap();
        let out = out_dir.join("night.md");
        convert(&path, "md", &out).unwrap();
        let md = std::fs::read_to_string(&out).unwrap();
        assert!(
            md.contains("# Chapter One") && md.contains("## Chapter Two"),
            "{md}"
        );
        let link = md
            .split("![A map](")
            .nth(1)
            .and_then(|rest| rest.split(')').next());
        let image = link.expect("the image is linked");
        assert!(image.starts_with("night-images/"), "{md}");
        assert!(out_dir.join(image).is_file());
    }

    #[test]
    fn converts_to_epub_with_its_text_headings_images_and_metadata() {
        let (dir, path) = write_book(&book());
        let out = dir.path().join("night.epub");
        convert(&path, "epub", &out).unwrap();
        let book = epub::read(&out).unwrap();
        assert_eq!(book.doc.meta.title.as_deref(), Some("The Night"));
        assert_eq!(book.doc.meta.authors, ["Ann Author", "Bo Writer"]);
        assert!(book.doc.meta.cover.is_some());
        let md = write::markdown::write(&book.doc);
        assert!(
            md.contains("# Chapter One") && md.contains("## Chapter Two"),
            "{md}"
        );
        assert!(md.contains("It was a **dark** night"), "{md}");
        assert!(md.contains("[Chapter Two](#chapter-two)"), "{md}");
        let images = images(&book.doc);
        assert_eq!(images.len(), 1, "{images:?}");
        assert!(Path::new(&images[0]).is_file());
    }

    #[test]
    fn converts_to_pdf() {
        let (dir, path) = write_book(&build::Book {
            html: b"<body><h1>Title</h1><p>Text <img recindex=\"1\" alt=\"x\"/></p></body>"
                .to_vec(),
            images: vec![png()],
            ..build::Book::default()
        });
        let out = dir.path().join("night.pdf");
        convert(&path, "pdf", &out).unwrap();
        assert!(std::fs::read(&out).unwrap().starts_with(b"%PDF"));
    }
}

//! The parts of an ODT file besides its text and styles: the images and
//! formulas it holds, its metadata and manifest, and the zip they're
//! packed in.

use std::collections::HashMap;
use std::io::{Cursor, Write};
use std::path::Path;

use base64::Engine;
use pulldown_latex::config::DisplayMode;
use zip::write::SimpleFileOptions;

use super::super::html;
use super::super::xhtml::{self, Hooks, escape_attr, escape_text};
use crate::converter::document::native::ast::Document;
use crate::converter::document::native::local_path;

pub(super) const MIMETYPE: &str = "application/vnd.oasis.opendocument.text";

/// Why an image isn't in the file, which shows its alt text instead.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Unpackaged {
    /// On the web: the file holds only what it's given.
    Remote,
    /// SVG, which not every reader of ODT draws.
    Svg,
    /// Missing, or in a format that can't be read.
    Unreadable,
}

/// An image in the file, under `Pictures/`.
pub(super) struct Picture {
    pub path: String,
    pub media_type: &'static str,
    pub data: Vec<u8>,
    /// Its size in pixels.
    pub width: u32,
    pub height: u32,
}

/// The images packaged into the file, each source once.
pub(super) struct Images<'a> {
    base: &'a Path,
    /// Each source seen, by file path or `data:` URL, and what came of it.
    by_source: HashMap<String, Result<usize, Unpackaged>>,
    pub pictures: Vec<Picture>,
}

impl<'a> Images<'a> {
    pub fn new(base: &'a Path) -> Self {
        Images {
            base,
            by_source: HashMap::new(),
            pictures: Vec::new(),
        }
    }

    /// The index in [`Images::pictures`] of the image at `url`, packaged
    /// the first time it's asked for: PNG and JPEG as they are, other
    /// rasters as PNG.
    pub fn add(&mut self, url: &str) -> Result<usize, Unpackaged> {
        let path = local_path(url, self.base);
        let key = match &path {
            Some(path) => path.to_string_lossy().into_owned(),
            None => url.to_string(),
        };
        if let Some(found) = self.by_source.get(&key) {
            return *found;
        }
        let found = load(url, path.as_deref()).map(|loaded| {
            self.pictures.push(Picture {
                path: format!("Pictures/{}.{}", self.pictures.len() + 1, loaded.ext),
                media_type: loaded.media_type,
                data: loaded.data,
                width: loaded.width,
                height: loaded.height,
            });
            self.pictures.len() - 1
        });
        self.by_source.insert(key, found);
        found
    }
}

/// The image at `url`, the file at `path` where it's one found beside the
/// input.
fn load(url: &str, path: Option<&Path>) -> Result<Loaded, Unpackaged> {
    if let Some(data_url) = url.strip_prefix("data:") {
        return load_data_url(data_url);
    }
    if is_remote(url) {
        return Err(Unpackaged::Remote);
    }
    let name = url
        .split(['?', '#'])
        .next()
        .unwrap_or(url)
        .to_ascii_lowercase();
    if name.ends_with(".svg") || name.ends_with(".svgz") {
        return Err(Unpackaged::Svg);
    }
    let data =
        std::fs::read(path.ok_or(Unpackaged::Unreadable)?).map_err(|_| Unpackaged::Unreadable)?;
    packaged(data)
}

/// An image's bytes as packaged.
struct Loaded {
    ext: &'static str,
    media_type: &'static str,
    data: Vec<u8>,
    width: u32,
    height: u32,
}

/// Whether `url` names a file on the web (or another computer), not one
/// beside the input.
fn is_remote(url: &str) -> bool {
    url.starts_with("//") || (url.contains("://") && !url.starts_with("file://"))
}

/// A `data:` URL's image (`url` without the `data:`): base64 PNG, JPEG or
/// another raster.
fn load_data_url(url: &str) -> Result<Loaded, Unpackaged> {
    let (header, payload) = url.split_once(',').ok_or(Unpackaged::Unreadable)?;
    let mut params = header.split(';');
    let media_type = params.next().unwrap_or("").trim().to_ascii_lowercase();
    if media_type == "image/svg+xml" {
        return Err(Unpackaged::Svg);
    }
    if !media_type.starts_with("image/") || !params.any(|p| p.trim().eq_ignore_ascii_case("base64"))
    {
        return Err(Unpackaged::Unreadable);
    }
    let data = base64::engine::general_purpose::STANDARD
        .decode(payload.trim())
        .map_err(|_| Unpackaged::Unreadable)?;
    packaged(data)
}

/// `data` as packaged: PNG and JPEG as they are, other rasters converted
/// to PNG, which every reader of ODT draws.
fn packaged(data: Vec<u8>) -> Result<Loaded, Unpackaged> {
    let reader = ::image::ImageReader::new(Cursor::new(&data))
        .with_guessed_format()
        .map_err(|_| Unpackaged::Unreadable)?;
    let kept = match reader.format() {
        Some(::image::ImageFormat::Png) => Some(("png", "image/png")),
        Some(::image::ImageFormat::Jpeg) => Some(("jpg", "image/jpeg")),
        _ => None,
    };
    if let Some((ext, media_type)) = kept {
        let (width, height) = reader
            .into_dimensions()
            .map_err(|_| Unpackaged::Unreadable)?;
        return Ok(Loaded {
            ext,
            media_type,
            data,
            width,
            height,
        });
    }
    if reader.format().is_none() && looks_like_svg(&data) {
        return Err(Unpackaged::Svg);
    }
    let image = reader.decode().map_err(|_| Unpackaged::Unreadable)?;
    let mut png = Vec::new();
    image
        .write_to(&mut Cursor::new(&mut png), ::image::ImageFormat::Png)
        .map_err(|_| Unpackaged::Unreadable)?;
    Ok(Loaded {
        ext: "png",
        media_type: "image/png",
        data: png,
        width: image.width(),
        height: image.height(),
    })
}

/// Whether `data` is SVG, whatever its file is called.
fn looks_like_svg(data: &[u8]) -> bool {
    let head = String::from_utf8_lossy(&data[..data.len().min(1024)]).to_ascii_lowercase();
    let head = head.trim_start_matches('\u{feff}').trim_start();
    head.starts_with('<') && head.contains("<svg")
}

/// A formula object's `content.xml`: TeX `tex` as MathML, which keeps the
/// TeX in an annotation, or `None` where it can't be made.
pub(super) fn mathml(tex: &str, display: DisplayMode) -> Option<String> {
    let math = html::math(tex, display);
    if !math.starts_with("<math") {
        return None;
    }
    // pulldown-latex writes HTML, which browsers read but XML doesn't (an
    // operator `<` as it is, `&nbsp;`), so it's read as HTML and written
    // out as XML, in the MathML namespace. The `&nbsp;` it makes of `~` it
    // escapes, as if it were text.
    let math = math.replace("<mtext>&amp;nbsp;</mtext>", "<mtext>&nbsp;</mtext>");
    let mut image = |src: &str| Some(src.to_string());
    let link = |href: &str| Some(href.to_string());
    let mut hooks = Hooks {
        image: &mut image,
        link: &link,
    };
    let math = xhtml::rewrite_urls(&math, &mut hooks);
    if !math.starts_with("<math xmlns=\"http://www.w3.org/1998/Math/MathML\"") {
        return None;
    }
    let document = format!("<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n{math}\n");
    roxmltree::Document::parse(&document).ok()?;
    Some(document)
}

/// `meta.xml`: the title, description, authors and language.
pub(super) fn meta_xml(doc: &Document, lang: Option<&str>) -> String {
    let mut meta = format!(
        "<meta:generator>Swift Shifter/{}</meta:generator>\n",
        env!("CARGO_PKG_VERSION")
    );
    if let Some(title) = &doc.meta.title {
        meta.push_str(&format!("<dc:title>{}</dc:title>\n", escape_text(title)));
    }
    if let Some(description) = &doc.meta.description {
        meta.push_str(&format!(
            "<dc:description>{}</dc:description>\n",
            escape_text(description)
        ));
    }
    if !doc.meta.authors.is_empty() {
        let authors = escape_text(&doc.meta.authors.join("; "));
        meta.push_str(&format!(
            "<meta:initial-creator>{authors}</meta:initial-creator>\n<dc:creator>{authors}</dc:creator>\n"
        ));
    }
    if let Some(lang) = lang {
        meta.push_str(&format!(
            "<dc:language>{}</dc:language>\n",
            escape_text(lang)
        ));
    }
    format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n\
         <office:document-meta xmlns:office=\"urn:oasis:names:tc:opendocument:xmlns:office:1.0\" \
         xmlns:meta=\"urn:oasis:names:tc:opendocument:xmlns:meta:1.0\" \
         xmlns:dc=\"http://purl.org/dc/elements/1.1/\" office:version=\"1.3\">\n\
         <office:meta>\n{meta}</office:meta>\n</office:document-meta>\n"
    )
}

/// `settings.xml`: formulas in text sit on its baseline, as LibreOffice
/// sets them in documents it makes (an older document's default is to
/// centre them on the line).
pub(super) const SETTINGS_XML: &str = "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n\
<office:document-settings xmlns:office=\"urn:oasis:names:tc:opendocument:xmlns:office:1.0\" \
xmlns:config=\"urn:oasis:names:tc:opendocument:xmlns:config:1.0\" office:version=\"1.3\">\n\
<office:settings>\n<config:config-item-set config:name=\"ooo:configuration-settings\">\n\
<config:config-item config:name=\"MathBaselineAlignment\" config:type=\"boolean\">true</config:config-item>\n\
</config:config-item-set>\n</office:settings>\n</office:document-settings>\n";

/// The folder formula `n` (1-based) is packaged in.
pub(super) fn formula_dir(n: usize) -> String {
    format!("Object {n}")
}

/// `META-INF/manifest.xml`, listing every file but itself and `mimetype`.
pub(super) fn manifest_xml(
    files: &[(String, Vec<u8>)],
    pictures: &[Picture],
    formulas: usize,
) -> String {
    let mut entries = format!(
        "<manifest:file-entry manifest:full-path=\"/\" manifest:version=\"1.3\" manifest:media-type=\"{MIMETYPE}\"/>\n"
    );
    for n in 1..=formulas {
        entries.push_str(&format!(
            "<manifest:file-entry manifest:full-path=\"{}/\" manifest:version=\"1.3\" \
             manifest:media-type=\"application/vnd.oasis.opendocument.formula\"/>\n",
            escape_attr(&formula_dir(n))
        ));
    }
    for (path, _) in files {
        let media_type = pictures
            .iter()
            .find(|picture| picture.path == *path)
            .map_or("text/xml", |picture| picture.media_type);
        entries.push_str(&format!(
            "<manifest:file-entry manifest:full-path=\"{}\" manifest:media-type=\"{media_type}\"/>\n",
            escape_attr(path)
        ));
    }
    format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n\
         <manifest:manifest xmlns:manifest=\"urn:oasis:names:tc:opendocument:xmlns:manifest:1.0\" manifest:version=\"1.3\">\n\
         {entries}</manifest:manifest>\n"
    )
}

/// The file: `mimetype` first and uncompressed, as readers require, then
/// the manifest and `files`.
pub(super) fn zip(manifest: &str, files: &[(String, Vec<u8>)]) -> Result<Vec<u8>, String> {
    let error = |e: &dyn std::fmt::Display| format!("Failed to write the ODT: {e}");
    let mut zip = zip::ZipWriter::new(Cursor::new(Vec::new()));
    let stored = SimpleFileOptions::default().compression_method(zip::CompressionMethod::Stored);
    let deflated =
        SimpleFileOptions::default().compression_method(zip::CompressionMethod::Deflated);
    zip.start_file("mimetype", stored).map_err(|e| error(&e))?;
    zip.write_all(MIMETYPE.as_bytes()).map_err(|e| error(&e))?;
    zip.start_file("META-INF/manifest.xml", deflated)
        .map_err(|e| error(&e))?;
    zip.write_all(manifest.as_bytes()).map_err(|e| error(&e))?;
    for (name, data) in files {
        zip.start_file(name.as_str(), deflated)
            .map_err(|e| error(&e))?;
        zip.write_all(data).map_err(|e| error(&e))?;
    }
    Ok(zip.finish().map_err(|e| error(&e))?.into_inner())
}

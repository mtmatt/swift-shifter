//! Images packaged into the DOCX: PNG and JPEG as they are, other rasters
//! as PNG, each source once, with its size in pixels.

use std::collections::HashMap;
use std::io::Cursor;
use std::path::{Path, PathBuf};

use base64::Engine;

use crate::converter::document::native::local_path;

/// Why an image couldn't be packaged, and is shown as its alt text.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Unpackaged {
    /// Word shows SVG only beside a raster copy, which nothing here makes.
    Svg,
    /// Remote, missing, or not an image the `image` crate reads.
    Other,
}

pub(super) struct MediaFile {
    /// Its path in the package, under `word/`: `media/image1.png`.
    pub name: String,
    pub data: Vec<u8>,
    pub width: u32,
    pub height: u32,
}

pub(super) struct Media {
    base: PathBuf,
    /// Each source seen, by file path or `data:` URL.
    by_source: HashMap<String, Result<usize, Unpackaged>>,
    pub files: Vec<MediaFile>,
}

impl Media {
    pub fn new(base: &Path) -> Self {
        Media {
            base: base.to_path_buf(),
            by_source: HashMap::new(),
            files: Vec::new(),
        }
    }

    /// The index in [`Media::files`] of the image `src` (a path relative to
    /// the base folder, a `file://` URL or a `data:` URL), packaged the
    /// first time it's asked for.
    pub fn add(&mut self, src: &str) -> Result<usize, Unpackaged> {
        let path = if src.starts_with("data:") {
            None
        } else {
            match local_path(src, &self.base) {
                Some(path) => Some(path),
                None if is_svg_name(src) => return Err(Unpackaged::Svg),
                None => return Err(Unpackaged::Other),
            }
        };
        // Canonical, so `a.png` and `./a.png` are one image.
        let key = match &path {
            Some(path) => std::fs::canonicalize(path)
                .unwrap_or_else(|_| path.clone())
                .to_string_lossy()
                .into_owned(),
            None => src.to_string(),
        };
        if let Some(found) = self.by_source.get(&key) {
            return *found;
        }
        let loaded = match &path {
            Some(path) if is_svg_name(&path.to_string_lossy()) => Err(Unpackaged::Svg),
            Some(path) => std::fs::read(path)
                .map_err(|_| Unpackaged::Other)
                .and_then(|data| raster(data)),
            None => data_url(src),
        };
        let found = loaded.map(|(data, ext, (width, height))| {
            self.files.push(MediaFile {
                name: format!("media/image{}.{ext}", self.files.len() + 1),
                data,
                width,
                height,
            });
            self.files.len() - 1
        });
        self.by_source.insert(key, found);
        found
    }
}

/// Whether a path or URL names an SVG file, by its extension.
fn is_svg_name(src: &str) -> bool {
    let path = src.split(['?', '#']).next().unwrap_or(src);
    path.to_ascii_lowercase().ends_with(".svg")
}

type Loaded = (Vec<u8>, &'static str, (u32, u32));

/// A base64 `data:image/…` URL, as saved web pages embed images.
fn data_url(url: &str) -> Result<Loaded, Unpackaged> {
    let (header, payload) = url
        .strip_prefix("data:")
        .and_then(|rest| rest.split_once(','))
        .ok_or(Unpackaged::Other)?;
    let mut params = header.split(';');
    let media_type = params.next().unwrap_or("").to_ascii_lowercase();
    if media_type == "image/svg+xml" {
        return Err(Unpackaged::Svg);
    }
    if !media_type.starts_with("image/") || !params.any(|p| p.eq_ignore_ascii_case("base64")) {
        return Err(Unpackaged::Other);
    }
    let data = base64::engine::general_purpose::STANDARD
        .decode(payload.trim())
        .map_err(|_| Unpackaged::Other)?;
    raster(data)
}

/// PNG and JPEG data as they are, anything else the `image` crate reads as
/// PNG, each with its extension and its size in pixels.
fn raster(data: Vec<u8>) -> Result<Loaded, Unpackaged> {
    let looks_like_svg = {
        let head = String::from_utf8_lossy(&data[..data.len().min(512)]).to_ascii_lowercase();
        head.contains("<svg")
    };
    if looks_like_svg {
        return Err(Unpackaged::Svg);
    }
    let format = ::image::guess_format(&data).map_err(|_| Unpackaged::Other)?;
    let ext = match format {
        ::image::ImageFormat::Png => "png",
        ::image::ImageFormat::Jpeg => "jpeg",
        _ => {
            let image = ::image::load_from_memory(&data).map_err(|_| Unpackaged::Other)?;
            let size = (image.width(), image.height());
            let mut png = Vec::new();
            image
                .write_to(&mut Cursor::new(&mut png), ::image::ImageFormat::Png)
                .map_err(|_| Unpackaged::Other)?;
            return Ok((png, "png", size));
        }
    };
    let size = ::image::ImageReader::with_format(Cursor::new(&data), format)
        .into_dimensions()
        .map_err(|_| Unpackaged::Other)?;
    if size.0 == 0 || size.1 == 0 {
        return Err(Unpackaged::Other);
    }
    Ok((data, ext, size))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn png(width: u32, height: u32) -> Vec<u8> {
        let mut data = Vec::new();
        ::image::RgbImage::new(width, height)
            .write_to(&mut Cursor::new(&mut data), ::image::ImageFormat::Png)
            .unwrap();
        data
    }

    #[test]
    fn images_are_packaged_once_with_their_size() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("a.png"), png(4, 3)).unwrap();
        ::image::RgbImage::new(5, 2)
            .save(dir.path().join("b.bmp"))
            .unwrap();
        ::image::RgbImage::new(2, 2)
            .save(dir.path().join("c.jpg"))
            .unwrap();
        std::fs::write(dir.path().join("d.svg"), "<svg/>").unwrap();
        let mut media = Media::new(dir.path());
        assert_eq!(media.add("a.png"), Ok(0));
        assert_eq!(media.add("./a.png"), Ok(0), "the same file again");
        assert_eq!(media.add("b.bmp"), Ok(1));
        assert_eq!(media.add("c.jpg"), Ok(2));
        assert_eq!(media.add("d.svg"), Err(Unpackaged::Svg));
        assert_eq!(media.add("gone.svg"), Err(Unpackaged::Svg));
        assert_eq!(media.add("gone.png"), Err(Unpackaged::Other));
        assert_eq!(media.add("https://e.org/x.png"), Err(Unpackaged::Other));
        let names: Vec<_> = media.files.iter().map(|f| f.name.as_str()).collect();
        assert_eq!(
            names,
            ["media/image1.png", "media/image2.png", "media/image3.jpeg"]
        );
        assert_eq!((media.files[0].width, media.files[0].height), (4, 3));
        // The BMP became a PNG.
        assert!(media.files[1].data.starts_with(b"\x89PNG"));
        assert_eq!((media.files[1].width, media.files[1].height), (5, 2));
    }

    #[test]
    fn data_urls_are_packaged() {
        let b64 = |data: &[u8]| base64::engine::general_purpose::STANDARD.encode(data);
        let mut media = Media::new(Path::new("."));
        let url = format!("data:image/png;base64,{}", b64(&png(2, 2)));
        assert_eq!(media.add(&url), Ok(0));
        assert_eq!(media.files[0].data, png(2, 2));
        assert_eq!(
            media.add("data:image/svg+xml;base64,PHN2Zy8+"),
            Err(Unpackaged::Svg)
        );
        assert_eq!(media.add("data:text/plain,hi"), Err(Unpackaged::Other));
    }
}
